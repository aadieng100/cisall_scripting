# Rust Shell Project

Ce projet est une implémentation simple d'un shell Unix en Rust. Il offre des fonctionnalités de base similaires à celles de BusyBox, permettant d'exécuter des commandes courantes sans dépendre de binaires externes.

## Fonctionnalités

- Prompt simple (`┌──({username}z𝟘𝟙{hostname})-[{path}]\n└─$`)
- Exécution de commandes de base
- Gestion des erreurs avec des messages adaptés
- Interruption du programme avec Ctrl+D
- Suspension du programme avec Ctrl+z

### Commandes implémentées

- `echo`
- `cd`
- `ls` (incluant les options `-l`, `-a`, et `-F`)
- `pwd`
- `cat`
- `cp`
- `rm` (incluant l'option `-r`)
- `mv`
- `mkdir`
- `exit`
- `jobs` (incluant l'option `-l` `-p``-r``-s`)
- `fg`
- `bg`
- `kill`

## Prérequis

- Rust (édition 2021 ou ultérieure)
- Cargo

## Installation

1. Clonez ce dépôt :
   ```
   git clone https://github.com/votre-nom-utilisateur/rust-shell.git
   cd rust-shell
   ```

2. Compilez le projet :
   ```
   cargo build --release
   ```

## Utilisation

Pour lancer le shell, exécutez :

```
./target/release/rust-shell
```

Vous verrez alors le prompt `┌──({username}z𝟘𝟙{hostname})-[{path}]\n└─$`. Vous pouvez maintenant entrer des commandes.

Exemples d'utilisation :

```
$ pwd
/home/user/projects/rust-shell
$ ls
Cargo.toml  src  target  README.md
$ echo "Hello, Rust Shell!"
Hello, Rust Shell!
$ mkdir test_dir
$ cd test_dir
$ pwd
/home/user/projects/rust-shell/test_dir
$ exit
```

## Contribuer

Les contributions sont les bienvenues ! N'hésitez pas à ouvrir une issue ou à soumettre une pull request.(Cisall, Mouwade, Itine, Abdouladieng)

## Licence

Ce projet est sous licence MIT. Voir le fichier `LICENSE` pour plus de détails.

## Contact

Pour toute question ou suggestion, veuillez ouvrir une issue dans ce dépôt GitTea.