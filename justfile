[working-directory: '.']
containerize action="start":
    #!/usr/bin/env bash
    set -euo pipefail
    
    key="$HOME/.ssh/mcserv"

    # Create the SSH key pair (ssh-keygen asks for the password itself)
    create_key() {
        echo "Choose a password for the new SSH private key ($key)"
        mkdir -p -m 700 "$HOME/.ssh"
        rm -f "$key.new" "$key.new.pub"
        ssh-keygen -q -t ed25519 -C mcserv -f "$key.new"
        mv "$key.new" "$key"
        mv "$key.new.pub" "$key.pub"
    }

    # Add the public key to the container, unless it is already there
    install_key() {
        docker compose exec -T -u mcadmin mcserver bash -c '
            set -e
            umask 077
            keys=/home/mcadmin/.ssh/authorized_keys
            mkdir -p /home/mcadmin/.ssh
            touch "$keys"
            pub=$(cat)
            grep -qxF "$pub" "$keys" || echo "$pub" >> "$keys"
        ' < "$key.pub"
    }

    if [ "{{action}}" = "start" ]; then
        container=$(docker compose ps -aq mcserver)
        if [ ! -f "$key" ]; then
            create_key
        elif [ -z "$container" ]; then
            read -rp "$key already exists. Replace it with a new key? [y/N] " answer
            if [[ "$answer" =~ ^[Yy]$ ]]; then
                create_key
            fi
        fi

        cargo build --release --manifest-path mcserv/Cargo.toml
        docker compose up -d
        install_key
        echo "SSH: ssh -i $key -p 2200 mcadmin@localhost"
        docker compose exec -u mcadmin mcserver bash || true
    elif [ "{{action}}" = "stop" ]; then
        docker compose stop
    elif [ "{{action}}" = "delete" ]; then
        docker compose down
    elif [ "{{action}}" = "build" ]; then
        cargo build --release --manifest-path mcserv/Cargo.toml
        docker compose build
    else
        echo "unknown action: {{action}}"
        exit 1
    fi