#!/bin/bash

# Prompt the user to enter the name of the folder
read -p "Enter directory name: " folder_name

# Trim leading and trailing whitespace
folder_name=$(echo "$folder_name" | xargs)

# Check if the folder name is empty
if [ -z "$folder_name" ]; then
    echo ""
    exit 1
fi

# Check if the folder already exists
if [ -d "$folder_name" ]; then
    echo "Directory exists."
else
    # Create the folder
    mkdir "$folder_name"

    # Check if the creation was successful
    if [ $? -eq 0 ]; then
        echo "Directory created."
    else
        echo "Failed to create directory."
    fi
fi
