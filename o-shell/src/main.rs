//std crate
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs::{self, create_dir_all, remove_dir_all, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, SystemTime};

//other crate
use colored::*;
use hostname::get;
use nix::sys::signal::{self, SigHandler, Signal};
use nix::unistd::Pid;

//rustiline crate
use rustyline::completion::{Completer, FilenameCompleter, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::{Highlighter, MatchingBracketHighlighter};
use rustyline::hint::{Hinter, HistoryHinter};
use rustyline::validate::Validator;
use rustyline::Editor;
use rustyline_derive::Helper;

struct ShellContext {
    variables: HashMap<String, String>,
}

impl ShellContext {
    fn new() -> Self {
        ShellContext {
            variables: HashMap::new(),
        }
    }

    fn set_variable(&mut self, name: String, value: String) {
        self.variables.insert(name, value);
    }

    fn run_script(&self, script_path: &str) -> io::Result<()> {
        let file = File::open(script_path)?;
        let mut reader = BufReader::new(file);
        let mut first_line = String::new();
        reader.read_line(&mut first_line)?;

        // Detect interpreter from shebang or file extension
        let interpreter = if first_line.starts_with("#!") {
            first_line[2..].trim().to_string()
        } else {
            // Use file extension to determine shell if no shebang is present
            match Path::new(script_path).extension().and_then(|s| s.to_str()) {
                Some("sh") => "/bin/sh".to_string(),
                Some("bash") => "/bin/bash".to_string(),
                Some("dash") => "/bin/dash".to_string(),
                Some("ash") => "/bin/ash".to_string(),
                _ => "/bin/sh".to_string(), // Default to sh if unknown
            }
        };

        // Run the script with the detected interpreter
        let output = Command::new(&interpreter).arg(script_path).output()?;

        io::stdout().write_all(&output.stdout)?;
        io::stderr().write_all(&output.stderr)?;

        Ok(())
    }

    fn execute_line(&mut self, line: &str) -> io::Result<()> {
        if line.trim().is_empty() {
            return Ok(());
        }
        if line.contains('=') && !line.contains(' ') {
            // Variable assignment
            let parts: Vec<&str> = line.splitn(2, '=').collect();
            if parts.len() == 2 {
                let name = parts[0].trim();
                let value = parts[1].trim().trim_matches('"');
                self.set_variable(name.to_string(), value.to_string());
                return Ok(());
            }
        }

        if line.starts_with("for ") {
            // Improved for loop implementation
            let loop_parts: Vec<&str> = line.splitn(2, "do").collect();
            if loop_parts.len() == 2 {
                let condition = loop_parts[0]
                    .trim()
                    .trim_start_matches("for ")
                    .trim_end_matches(';');
                let body = loop_parts[1].trim().trim_end_matches("done");

                if condition.starts_with("((") && condition.ends_with("))") {
                    let c_style_loop = condition.trim_start_matches("((").trim_end_matches("))");
                    let loop_parts: Vec<&str> = c_style_loop.split(';').collect();
                    if loop_parts.len() == 3 {
                        let init = loop_parts[0].trim();
                        let cond = loop_parts[1].trim();
                        //let incr = loop_parts[2].trim();

                        // Parse and execute the C-style for loop
                        let init_parts: Vec<&str> = init.split('=').collect();
                        if init_parts.len() != 2 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "Invalid for loop initialization",
                            ));
                        }
                        let var_name = init_parts[0].trim();
                        let mut i = init_parts[1]
                            .trim()
                            .parse::<i32>()
                            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

                        while self.eval_condition(cond, i) {
                            self.set_variable(var_name.to_string(), i.to_string());
                            self.execute_line(body)?;
                            i += 1; // Simple increment, adjust as needed
                        }
                        return Ok(());
                    }
                }
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid for loop syntax",
            ));
        }

        // Command execution with variable substitution
        let expanded_line = self.expand_variables(line);
        let output = Command::new("sh").arg("-c").arg(&expanded_line).output()?;

        io::stdout().write_all(&output.stdout)?;
        io::stderr().write_all(&output.stderr)?;

        Ok(())
    }

    fn expand_variables(&self, line: &str) -> String {
        let mut result = line.to_string();
        for (name, value) in &self.variables {
            result = result.replace(&format!("${}", name), value);
        }
        result
    }

    fn eval_condition(&self, cond: &str, i: i32) -> bool {
        let parts: Vec<&str> = cond.split_whitespace().collect();
        if parts.len() == 3 {
            let left = parts[0].parse::<i32>().unwrap_or(i);
            let op = parts[1];
            let right = parts[2].parse::<i32>().unwrap_or(0);
            match op {
                "<" => left < right,
                ">" => left > right,
                "<=" => left <= right,
                ">=" => left >= right,
                "==" => left == right,
                "!=" => left != right,
                _ => false,
            }
        } else {
            false
        }
    }
}

fn main() -> rustyline::Result<()> {
    // Set up signal handler for SIGTSTP (Ctrl+Z)
    unsafe {
        signal::signal(Signal::SIGTSTP, SigHandler::Handler(handle_sigtstp)).unwrap();
    }

    clear_screen();

    let mut shell_context = ShellContext::new();
    let job_control = JobControl::new();
    job_control.start_monitoring();

    let mut rl = Editor::new()?;
    let helper = MyHelper {
        completer: FilenameCompleter::new(),
        highlighter: MatchingBracketHighlighter::new(),
        hinter: HistoryHinter {},
    };
    rl.set_helper(Some(helper));

    if rl.load_history("history.txt").is_err() {}

    loop {
        if SUSPEND_FLAG.load(Ordering::SeqCst) {
            // If Ctrl+Z was pressed, suspend the last job
            println!("it's not working");
            if let Err(e) = job_control.suspend_last_job() {
                eprintln!("Error: {}", e);
            }
            SUSPEND_FLAG.store(false, Ordering::SeqCst);
            continue;
        }

        let prompt = display_prompt();
        let readline = rl.readline(&prompt);
        match readline {
            Ok(line) => {
                rl.add_history_entry(line.as_str());
                let input = line.trim();

                if input == "exit" {
                    println!("Bye!");
                    break;
                }

                let mut parts = input.split_whitespace();
                let command = parts.next().unwrap_or("");
                let args: Vec<&str> = parts.collect();

                let is_background = args.last().map_or(false, |&arg| arg == "&");
                let args = if is_background {
                    &args[..args.len() - 1]
                } else {
                    &args
                };

                match command {
                    "jobs" => {
                        let show_pid = args.contains(&"-l");
                        let running_only = args.contains(&"-r");
                        let stopped_only = args.contains(&"-s");
                        let pids_only = args.contains(&"-p");
                        job_control.list_jobs(show_pid, running_only, stopped_only, pids_only);
                    }
                    "fg" => {
                        let job_id = args.get(0).and_then(|s| s.parse().ok());
                        if let Err(e) = job_control.fg(job_id) {
                            eprintln!("fg: {}", e);
                        }
                    }
                    "bg" => {
                        let job_id = args.get(0).and_then(|s| s.parse().ok());
                        if let Err(e) = job_control.bg(job_id) {
                            eprintln!("bg: {}", e);
                        }
                    }
                    "kill" => {
                        if let Some(arg) = args.get(0) {
                            let job_id = if arg.starts_with('%') {
                                arg[1..].parse().ok()
                            } else {
                                // For simplicity, we're treating non-% args as job IDs, not PIDs
                                arg.parse().ok()
                            };
                            if let Some(id) = job_id {
                                if let Err(e) = job_control.kill_job(id) {
                                    eprintln!("kill: {}", e);
                                }
                            } else {
                                eprintln!("kill: invalid job specification");
                            }
                        } else {
                            eprintln!("kill: usage: kill %job_id or kill job_id");
                        }
                    }
                    // Check if input is a script file path and call run_script
                    _ if Path::new(command).exists() => {
                        if let Err(e) = shell_context.run_script(command) {
                            eprintln!("Error running script: {}", e);
                        }
                    }
                    _ => {
                        if command.is_empty() {
                            continue;
                        }

                        // Check if it's a variable assignment
                        if input.contains('=') && !input.contains(' ') {
                            let parts: Vec<&str> = input.splitn(2, '=').collect();
                            if parts.len() == 2 {
                                let name = parts[0].trim();
                                let value = parts[1].trim().trim_matches('"');
                                shell_context.set_variable(name.to_string(), value.to_string());
                                continue;
                            }
                        }

                        // Execute the command with ShellContext
                        if let Err(e) = shell_context.execute_line(input) {
                            eprintln!("Error executing command: {}", e);
                        }

                        if !shell_context.variables.contains_key(command) {
                            let mut cmd = Command::new(command);
                            cmd.args(args);

                            if is_background {
                                cmd.stdout(Stdio::null());
                                cmd.stderr(Stdio::null());
                                match cmd.spawn() {
                                    Ok(child) => {
                                        let job_id = job_control.add_job(&input, child);
                                        if command == "python" {
                                            if let Some(job) =
                                                job_control.jobs.lock().unwrap().get(&job_id)
                                            {
                                                if let Err(e) =
                                                    signal::kill(job.pid, Signal::SIGSTOP)
                                                {
                                                    eprintln!(
                                                        "Failed to stop Python process: {}",
                                                        e
                                                    );
                                                }
                                                println!("[{}]+ Stopped        {}", job_id, input);
                                            }
                                        } else {
                                            println!("[{}]+ running        {}", job_id, input);
                                        }
                                    }
                                    Err(e) => eprintln!("Failed to execute command: {}", e),
                                }
                            } else {
                                match command {
                                    "echo" => echo_command(&args),
                                    "cd" => cd_command(&args),
                                    "pwd" => pwd_command(),
                                    "ls" => {
                                        if let Err(e) = ls_command(&args) {
                                            eprintln!("ls error: {}", e);
                                        }
                                    }
                                    "mkdir" => mkdir_command(&args),
                                    "rm" => rm_command(&args),
                                    "cat" => cat_command(&args),
                                    "cp" => cp_command(&args),
                                    "mv" => mv_command(&args),
                                    "touch" => touch_command(&args),
                                    "sleep" => sleep_command(&args),
                                    "clear" => clear_screen(),
                                    _ => {
                                        if let Err(_) = cmd.status() {
                                            eprintln!("");
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                println!("\nExiting...");
                break;
            }
            Err(err) => {
                println!("Error: {:?}", err);
                break;
            }
        }
    }
    rl.save_history("history.txt")
}

//displaying prompt
fn display_prompt() -> String {
    let username = env::var("USER").unwrap_or_else(|_| "user".to_string());
    let hostname = get().unwrap().into_string().unwrap();
    let current_dir = env::current_dir().unwrap();
    let path = current_dir.to_str().unwrap_or("~");

    format!(
        "┌──({username}z𝟘𝟙{hostname})-[{path}]\n└─$ ",
        username = username.bright_green(),
        hostname = hostname.red(),
        path = path.bright_cyan()
    )
}

//commande clear
fn clear_screen() {
    Command::new("clear").status().unwrap();
}

// Add sleep command
fn sleep_command(args: &[&str]) {
    if let Some(arg) = args.get(0) {
        if let Ok(duration) = arg.parse::<u64>() {
            sleep(Duration::from_secs(duration));
        } else {
            eprintln!("sleep: invalid time interval");
        }
    } else {
        eprintln!("sleep: missing time interval");
    }
}

// Commande echo
fn echo_command(args: &[&str]) {
    println!("{}", args.join(" "));
}

// Commande cd
fn cd_command(args: &[&str]) {
    if args.is_empty() {
        if let Err(e) = env::set_current_dir("/") {
            eprintln!("cd: {}", e);
        }
    } else if let Err(e) = env::set_current_dir(args[0]) {
        eprintln!("cd: {}", e);
    }
}

// Commande pwd
fn pwd_command() {
    match env::current_dir() {
        Ok(path) => println!("{}", path.display()),
        Err(e) => eprintln!("pwd: {}", e.to_string().red()),
    }
}

#[derive(Helper)]
struct MyHelper {
    completer: FilenameCompleter,
    highlighter: MatchingBracketHighlighter,
    hinter: HistoryHinter,
}

impl Completer for MyHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        self.completer.complete(line, pos, ctx)
    }
}

impl Hinter for MyHelper {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, ctx: &rustyline::Context<'_>) -> Option<String> {
        self.hinter.hint(line, pos, ctx)
    }
}

impl Highlighter for MyHelper {
    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> std::borrow::Cow<'b, str> {
        self.highlighter.highlight_prompt(prompt, default)
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> std::borrow::Cow<'h, str> {
        self.highlighter.highlight_hint(hint)
    }

    fn highlight<'l>(&self, line: &'l str, pos: usize) -> std::borrow::Cow<'l, str> {
        self.highlighter.highlight(line, pos)
    }

    fn highlight_char(&self, line: &str, pos: usize) -> bool {
        self.highlighter.highlight_char(line, pos)
    }
}

impl Validator for MyHelper {}

// Ajouter une structure pour gérer la redirection
#[derive(Default)]
struct Redirection {
    stdout: Option<String>,
    stderr: Option<String>,
    stderr_to_stdout: bool,
}

impl Redirection {
    fn new() -> Self {
        Redirection {
            stdout: None,
            stderr: None,
            stderr_to_stdout: false,
        }
    }

    fn parse_redirections<'a>(args: &'a [&'a str]) -> (Vec<&'a str>, Self) {
        let mut redirection = Redirection::new();
        let mut cleaned_args = Vec::new();
        let mut i = 0;

        while i < args.len() {
            match args[i] {
                ">" | "1>" => {
                    if i + 1 < args.len() {
                        redirection.stdout = Some(args[i + 1].to_string());
                        i += 2;
                        continue;
                    }
                }
                "2>" => {
                    if i + 1 < args.len() {
                        if args[i + 1] == "1" {
                            redirection.stderr_to_stdout = true;
                        } else {
                            redirection.stderr = Some(args[i + 1].to_string());
                        }
                        i += 2;
                        continue;
                    }
                }
                arg => cleaned_args.push(arg),
            }
            i += 1;
        }

        (cleaned_args, redirection)
    }
}

struct Output {
    stdout: Box<dyn Write>,
    stderr: Box<dyn Write>,
}

impl Output {
    fn new(redirection: &Redirection) -> io::Result<Self> {
        let stdout: Box<dyn Write> = match &redirection.stdout {
            Some(path) if path == "/dev/null" => Box::new(io::sink()),
            Some(path) => Box::new(
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(path)?,
            ),
            None => Box::new(io::stdout()),
        };

        let stderr: Box<dyn Write> = if redirection.stderr_to_stdout {
            Box::new(io::stdout())
        } else {
            match &redirection.stderr {
                Some(path) if path == "/dev/null" => Box::new(io::sink()),
                Some(path) => Box::new(
                    OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(path)?,
                ),
                None => Box::new(io::stderr()),
            }
        };

        Ok(Output { stdout, stderr })
    }
}

// Commande ls
fn ls_command(args: &[&str]) -> io::Result<()> {
    let (args, redirection) = Redirection::parse_redirections(args);
    let mut output = Output::new(&redirection)?;

    let mut show_hidden = false;
    let mut long_format = false;
    let mut flag_f = false;
    let mut recursive = false;
    let mut reverse = false;

    let mut paths = vec![env::current_dir()?];

    for arg in &args {
        if arg.starts_with('-') {
            for flag in arg.chars().skip(1) {
                match flag {
                    'a' => show_hidden = true,
                    'l' => long_format = true,
                    'F' => flag_f = true,
                    'R' => recursive = true,
                    'r' => reverse = true,
                    _ => writeln!(output.stderr, "ls: invalid option -- ''")?,
                }
            }
        } else if *arg != "/" {
            paths.push(PathBuf::from(arg));
        }
    }

    for path in &paths {
        if recursive {
            ls_recursive(
                path,
                show_hidden,
                long_format,
                flag_f,
                reverse,
                0,
                &mut output,
            )?;
        } else {
            ls_directory(path, show_hidden, long_format, flag_f, reverse, &mut output)?;
        }
    }

    Ok(())
}

// Fonction pour lister un répertoire avec les options fournies
fn ls_directory(
    path: &Path,
    show_hidden: bool,
    long_format: bool,
    flag_f: bool,
    reverse: bool,
    output: &mut Output,
) -> io::Result<()> {
    let mut entries = BTreeSet::new();

    // Toujours ajouter "." et ".." si show_hidden est vrai
    if show_hidden {
        entries.insert(".".to_string());
        entries.insert("..".to_string());
    }

    if let Ok(dir) = fs::read_dir(path) {
        for entry in dir {
            if let Ok(entry) = entry {
                let file_name = entry.file_name().to_string_lossy().to_string();
                if show_hidden || !file_name.starts_with('.') {
                    entries.insert(file_name);
                }
            }
        }
    }

    let entries: Vec<_> = if reverse {
        entries.into_iter().rev().collect()
    } else {
        entries.into_iter().collect()
    };

    if long_format {
        for entry in entries {
            let path = path.join(&entry);
            if let Ok(metadata) = fs::metadata(&path) {
                writeln!(
                    output.stdout,
                    "{} {} {} {} {} {}",
                    get_permissions_string(&metadata),
                    metadata.nlink(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.len(),
                    colorize_entry(&entry, &metadata, flag_f)
                )?;
            }
        }
    } else {
        // Affichage en colonnes
        display_in_columns(&entries, output)?;
    }

    Ok(())
}

fn display_in_columns(entries: &[String], output: &mut Output) -> io::Result<()> {
    // Obtenir la largeur du terminal
    let term_width = match term_size::dimensions() {
        Some((w, _)) => w,
        None => 80, // Valeur par défaut si impossible d'obtenir la taille du terminal
    };

    let max_width = entries.iter().map(|s| s.len()).max().unwrap_or(0);

    let column_width = max_width + 2; // 2 espaces entre les colonnes
    let num_columns = term_width / column_width;

    if num_columns == 0 {
        // Si les entrées sont trop larges, afficher une par ligne
        for entry in entries {
            writeln!(output.stdout, "{}", entry)?;
        }
        return Ok(());
    }

    let num_rows = (entries.len() + num_columns - 1) / num_columns;

    for row in 0..num_rows {
        for col in 0..num_columns {
            let index = col * num_rows + row;
            if index < entries.len() {
                write!(
                    output.stdout,
                    "{:<width$}",
                    entries[index],
                    width = column_width
                )?;
            }
        }
        writeln!(output.stdout)?;
    }

    Ok(())
}

fn colorize_entry(entry: &str, metadata: &fs::Metadata, flag_f: bool) -> String {
    let mut name = entry.to_string();
    if flag_f {
        let suffix = get_file_suffix(metadata);
        name.push_str(&suffix);
    }

    if metadata.is_dir() {
        name.blue().bold().to_string()
    } else {
        name
    }
}

fn ls_recursive(
    path: &Path,
    show_hidden: bool,
    long_format: bool,
    flag_f: bool,
    reverse: bool,
    depth: usize,
    output: &mut Output,
) -> io::Result<()> {
    let indent = "  ".repeat(depth);
    writeln!(
        output.stdout,
        "{}{}:",
        indent,
        path.display().to_string().blue().bold()
    )?;

    ls_directory(path, show_hidden, long_format, flag_f, reverse, output)?;

    if let Ok(dir) = fs::read_dir(path) {
        for entry in dir {
            if let Ok(entry) = entry {
                if entry.path().is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
                    ls_recursive(
                        &entry.path(),
                        show_hidden,
                        long_format,
                        flag_f,
                        reverse,
                        depth + 1,
                        output,
                    )?;
                }
            }
        }
    }

    Ok(())
}

// Fonction utilitaire pour obtenir la chaîne de permission
fn get_permissions_string(metadata: &fs::Metadata) -> String {
    let mut permissions = String::with_capacity(10);

    permissions.push(if metadata.is_dir() { 'd' } else { '-' });

    permissions.push(if metadata.mode() & 0o400 != 0 {
        'r'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o200 != 0 {
        'w'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o100 != 0 {
        'x'
    } else {
        '-'
    });

    permissions.push(if metadata.mode() & 0o040 != 0 {
        'r'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o020 != 0 {
        'w'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o010 != 0 {
        'x'
    } else {
        '-'
    });

    permissions.push(if metadata.mode() & 0o004 != 0 {
        'r'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o002 != 0 {
        'w'
    } else {
        '-'
    });
    permissions.push(if metadata.mode() & 0o001 != 0 {
        'x'
    } else {
        '-'
    });

    permissions
}

#[cfg(unix)]
fn get_unix_file_type(file_type: std::fs::FileType) -> Option<&'static str> {
    if file_type.is_socket() {
        Some("=")
    } else if file_type.is_fifo() {
        Some("|")
    } else {
        None
    }
}

fn get_file_suffix(metadata: &fs::Metadata) -> String {
    let file_type = metadata.file_type();

    if metadata.is_dir() {
        "/".to_string()
    } else if file_type.is_symlink() {
        "@".to_string()
    } else if metadata.is_file() && metadata.mode() & 0o111 != 0 {
        "*".to_string()
    } else if let Some(suffix) = get_unix_file_type(file_type) {
        suffix.to_string()
    } else {
        String::new()
    }
}

// Commande mkdir
fn mkdir_command(args: &[&str]) {
    if args.is_empty() {
        eprintln!("mkdir: missing argument");
    } else if let Err(e) = fs::create_dir(args[0]) {
        eprintln!("mkdir: {}", e);
    }
}

// Commande rm
fn rm_command(args: &[&str]) {
    if args.is_empty() {
        eprintln!("rm: missing argument");
    } else if args[0] == "-r" && args.len() > 1 {
        if let Err(e) = fs::remove_dir_all(args[1]) {
            eprintln!("rm: {}", e);
        }
    } else {
        if let Err(e) = fs::remove_file(args[0]) {
            eprintln!("rm: {}", e);
        }
    }
}

// Commande cat
fn cat_command(args: &[&str]) {
    if args.is_empty() {
        let stdin = io::stdin();
        let mut buffer = String::new();

        loop {
            match stdin.read_line(&mut buffer) {
                Ok(0) => break, // Break on EOF (Ctrl+D or similar)
                Ok(_) => print!("{}", buffer),
                Err(e) => {
                    eprintln!("cat: error reading from stdin: {}", e);
                    break;
                }
            }
            buffer.clear(); // Clear buffer for next input
        }
    }

    for filename in args {
        //println!("Attempting to read file: {}", filename); // Message de débogage
        let path = Path::new(filename);

        if !path.exists() {
            eprintln!("cat: {}: No such file or directory", filename);
            continue;
        }

        if !path.is_file() {
            eprintln!("cat: {}: Is a directory", filename);
            continue;
        }

        match File::open(path) {
            Ok(file) => {
                //println!("File opened successfully"); // Message de débogage
                let mut reader = BufReader::new(file);
                let mut buffer = Vec::new();

                match reader.read_to_end(&mut buffer) {
                    Ok(bytes_read) => {
                        //println!("Read {} bytes from file", bytes_read); // Message de débogage
                        if bytes_read == 0 {
                            println!("File is empty");
                        } else {
                            match io::stdout().write_all(&buffer) {
                                Ok(_) => {
                                    println!(""); // Message de débogage
                                    io::stdout().flush().unwrap(); // Assurez-vous que tout est écrit
                                }
                                Err(e) => eprintln!("cat: error writing to stdout: {}", e),
                            }
                        }
                    }
                    Err(e) => eprintln!("cat: {}: error reading file: {}", filename, e),
                }
            }
            Err(e) => match e.kind() {
                io::ErrorKind::NotFound => {
                    eprintln!("cat: {}: No such file or directory", filename)
                }
                io::ErrorKind::PermissionDenied => {
                    eprintln!("cat: {}: Permission denied", filename)
                }
                _ => eprintln!("cat: {}: {}", filename, e),
            },
        }
    }
}

// Commande cp (copier fichier)
fn cp_command(args: &[&str]) {
    if args.len() < 2 {
        eprintln!("cp: missing argument");
        return;
    }

    let source = Path::new(args[0]);
    let destination = Path::new(args[1]);

    if !source.is_file() {
        eprintln!("cp: source '{}' is not a file", source.display());
        return;
    }

    if destination.is_dir() {
        // Construire le chemin du fichier de destination
        let dest_file = destination.join(source.file_name().unwrap());
        match fs::copy(source, dest_file) {
            Ok(_) => println!("File copied successfully"),
            Err(e) => eprintln!("cp: {}", e),
        }
    } else {
        // Destination est un fichier
        match fs::copy(source, destination) {
            Ok(_) => println!("File copied successfully"),
            Err(e) => eprintln!("cp: {}", e),
        }
    }
}

// Commande mv (déplacer ou renommer fichier)
fn mv_command(args: &[&str]) {
    if args.len() < 2 {
        eprintln!("mv: missing argument");
        return;
    }

    let source = Path::new(args[0]);
    let destination = Path::new(args[1]);

    // Vérifiez si le dossier source existe
    if !source.exists() {
        eprintln!(
            "mv: source file or directory '{}' does not exist",
            source.display()
        );
        return;
    }

    // Si la source est un répertoire
    if source.is_dir() {
        // Si la destination est un répertoire, déplacez le répertoire source dedans
        let final_destination = if destination.is_dir() {
            destination.join(source.file_name().unwrap())
        } else {
            destination.to_path_buf()
        };

        match move_directory_recursively(source, &final_destination) {
            Ok(_) => {
                // Supprime le répertoire source après le déplacement
                if let Err(e) = remove_dir_all(source) {
                    eprintln!(
                        "mv: failed to remove source directory '{}': {}",
                        source.display(),
                        e
                    );
                } else {
                    println!(
                        "Directory moved successfully to '{}'",
                        final_destination.display()
                    );
                }
            }
            Err(e) => eprintln!("mv: failed to move directory '{}': {}", source.display(), e),
        }
    } else {
        // Si c'est un fichier, utiliser fs::rename
        let final_destination = if destination.is_dir() {
            destination.join(source.file_name().unwrap())
        } else {
            destination.to_path_buf()
        };

        match fs::rename(source, &final_destination) {
            Ok(_) => println!(
                "File moved successfully to '{}'",
                final_destination.display()
            ),
            Err(e) => eprintln!("mv: failed to move file '{}': {}", source.display(), e),
        }
    }
}

// Fonction pour déplacer un répertoire de manière récursive
fn move_directory_recursively(source: &Path, destination: &Path) -> io::Result<()> {
    if !destination.exists() {
        create_dir_all(destination)?;
    }

    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let entry_path = entry.path();
        let dest_path = destination.join(entry.file_name());

        if entry_path.is_dir() {
            move_directory_recursively(&entry_path, &dest_path)?;
        } else {
            fs::rename(&entry_path, &dest_path)?;
        }
    }
    Ok(())
}

// Commande touch (créer ou mettre à jour un fichier)
fn touch_command(args: &[&str]) {
    if args.is_empty() {
        eprintln!("touch: missing argument");
    } else {
        for filename in args {
            let path = Path::new(filename);
            if path.exists() {
                // Mettre à jour la date de modification
                let now = SystemTime::now();
                if let Err(e) =
                    filetime::set_file_mtime(path, filetime::FileTime::from_system_time(now))
                {
                    eprintln!("touch: error updating timestamp for '{}': {}", filename, e);
                }
            } else {
                // Créer un fichier vide
                if let Err(e) = OpenOptions::new().create(true).write(true).open(path) {
                    eprintln!("touch: error creating file '{}': {}", filename, e);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum JobStatus {
    Running,
    Stopped,
    Terminated,
}

#[derive(Debug)]
struct Job {
    id: usize,
    pid: Pid,
    command: String,
    status: JobStatus,
    process: Child,
}

#[derive(Clone)]
struct JobControl {
    jobs: Arc<Mutex<HashMap<usize, Job>>>,
    next_job_id: Arc<Mutex<usize>>,
}

impl JobControl {
    fn new() -> Self {
        JobControl {
            jobs: Arc::new(Mutex::new(HashMap::new())),
            next_job_id: Arc::new(Mutex::new(1)),
        }
    }

    fn add_job(&self, command: &str, process: Child) -> usize {
        let mut job_id = self.next_job_id.lock().unwrap();
        let id = *job_id;
        *job_id += 1;

        let job = Job {
            id,
            pid: Pid::from_raw(process.id() as i32),
            command: command.to_string(),
            status: if command.starts_with("python ") {
                JobStatus::Stopped
            } else {
                JobStatus::Running
            },
            process,
        };

        self.jobs.lock().unwrap().insert(id, job);
        id
    }

    fn list_jobs(&self, show_pid: bool, running_only: bool, stopped_only: bool, pids_only: bool) {
        let jobs = self.jobs.lock().unwrap();
        for (_, job) in jobs.iter() {
            let status_str = match job.status {
                JobStatus::Running => {
                    if stopped_only {
                        continue;
                    }
                    "Running"
                }
                JobStatus::Stopped => {
                    if running_only {
                        continue;
                    }
                    "Stopped"
                }
                JobStatus::Terminated => continue,
            };

            if show_pid {
                println!("[{}] {} {} {}", job.id, job.pid, status_str, job.command);
            } else if pids_only {
                println!("{}", job.pid);
            } else {
                println!("[{}] {} {}", job.id, status_str, job.command);
            }
        }
    }

    fn update_job_status(&self) {
        let mut jobs = self.jobs.lock().unwrap();
        let mut finished_jobs = Vec::new();

        for (job_id, job) in jobs.iter_mut() {
            match job.process.try_wait() {
                Ok(Some(_status)) => {
                    job.status = JobStatus::Terminated;
                    finished_jobs.push(*job_id);
                    println!("[{}] Terminated {}", job_id, job.command);
                }
                Ok(None) => (), // Still running
                Err(_) => {
                    finished_jobs.push(*job_id);
                }
            }
        }

        for job_id in finished_jobs {
            jobs.remove(&job_id);
        }
    }

    fn start_monitoring(&self) {
        let job_control = self.clone();
        thread::spawn(move || loop {
            job_control.update_job_status();
            thread::sleep(Duration::from_millis(100));
        });
    }

    //killing_job
    fn kill_job(&self, job_id: usize) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(job) = jobs.get_mut(&job_id) {
            job.process.kill().map_err(|e| e.to_string())?;
            job.status = JobStatus::Terminated;
            println!("[{}] Terminated      {}", job_id, job.command);
            jobs.remove(&job_id);
            Ok(())
        } else {
            Err(format!("No job with id {}", job_id))
        }
    }

    //foreground function
    fn fg(&self, job_id: Option<usize>) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        let job_id = job_id.unwrap_or_else(|| jobs.keys().max().cloned().unwrap_or(0));

        if let Some(job) = jobs.get_mut(&job_id) {
            println!("{}", job.command);
            job.status = JobStatus::Running;

            // Boucle pour attendre le job
            loop {
                match job.process.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() {
                            jobs.remove(&job_id);
                        } else {
                            job.status = JobStatus::Stopped;
                            println!("\n[{}]+    Stopped {}", job_id, job.command);
                        }
                        break; // Sortir de la boucle si le job est terminé
                    }
                    Ok(None) => {
                        // Vérifier si le signal de suspension a été reçu
                        if SUSPEND_FLAG.load(Ordering::SeqCst) {
                            // Suspendre le job
                            job.status = JobStatus::Stopped;
                            signal::kill(job.pid, Signal::SIGSTOP).map_err(|e| e.to_string())?;
                            println!("\n[{}]+ Stopped     {}", job_id, job.command);
                            SUSPEND_FLAG.store(false, Ordering::SeqCst);
                            break; // Sortir de la boucle après avoir suspendu le job
                        }
                    }
                    Err(e) => {
                        return Err(format!("Failed to wait for job: {}", e));
                    }
                }
                thread::sleep(Duration::from_millis(100)); // Ajouter un léger délai pour éviter de surcharger le CPU
            }
            Ok(())
        } else {
            Err(format!("No job with id {}", job_id))
        }
    }

    //background_function
    fn bg(&self, job_id: Option<usize>) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        let job_id = job_id.unwrap_or_else(|| jobs.keys().max().cloned().unwrap_or(0));

        if let Some(job) = jobs.get_mut(&job_id) {
            if let JobStatus::Stopped = job.status {
                job.status = JobStatus::Running;
                // Implement background continuation logic here
                // This is a simplified version; you'd need to handle process groups and signals
                println!("[{}]+   {} &", job_id, job.command);
                Ok(())
            } else {
                Err(format!("Job {} is not stopped", job_id))
            }
        } else {
            Err(format!("No job with id {}", job_id))
        }
    }
    // Add method to handle suspending the last job
    fn suspend_last_job(&self) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some((job_id, job)) = jobs
            .iter_mut()
            .filter(|(_, job)| matches!(job.status, JobStatus::Running))
            .last()
        {
            job.status = JobStatus::Stopped;
            // Send SIGSTOP signal to the process to stop it
            signal::kill(job.pid, Signal::SIGSTOP).map_err(|e| e.to_string())?;
            println!("\n[{}]+  Stopped       {}", job_id, job.command);
            Ok(())
        } else {
            Err("No running job to suspend".to_string())
        }
    }
}

// Shared flag to detect Ctrl+Z
static SUSPEND_FLAG: AtomicBool = AtomicBool::new(false);

// Signal handler for SIGTSTP (Ctrl+Z)
extern "C" fn handle_sigtstp(_: i32) {
    //print!("log handle_sigstp");
    SUSPEND_FLAG.store(true, Ordering::SeqCst);
}