[working-directory: '.']
containerize action="start":
    #!/usr/bin/env bash
    set -euo pipefail
    
    key="$HOME/.ssh/mcserv"

    # Print the container's authorized keys (also works while it is stopped)
    container_keys() {
        docker compose cp mcserver:/home/mcadmin/.ssh/authorized_keys - 2>/dev/null | tar -xO 2>/dev/null || true
    }

    # Check whether the container accepts our private key, by fingerprint
    container_has_key() {
        local fingerprint
        fingerprint=$(ssh-keygen -lf "$key" | cut -d' ' -f2)
        container_keys | ssh-keygen -lf - 2>/dev/null | grep -F "$fingerprint" > /dev/null
    }

    # Create a new key pair and swap it in for the old one, here and in the container
    keygen() {
        if [ -z "$(docker compose ps -q --status running mcserver)" ]; then
            echo "The container isn't running. Start it with: just containerize start"
            exit 1
        fi

        echo "Choose a password for the new SSH private key ($key)"
        mkdir -p -m 700 "$HOME/.ssh"
        rm -f "$key.new" "$key.new.pub"
        ssh-keygen -q -t ed25519 -C mcserv -f "$key.new"

        docker compose exec -T -u mcadmin mcserver bash -c '
            set -e
            umask 077
            keys=/home/mcadmin/.ssh/authorized_keys
            mkdir -p /home/mcadmin/.ssh
            touch "$keys"
            { grep -v " mcserv$" "$keys" || true; cat; } > "$keys.new"
            mv "$keys.new" "$keys"
        ' < "$key.new.pub"

        mv "$key.new" "$key"
        mv "$key.new.pub" "$key.pub"
        echo "New SSH key installed. Connect with: ssh -i $key -p 2200 mcadmin@localhost"
    }

    if [ "{{action}}" = "start" ]; then
        if [ ! -f "$key" ] && container_keys | grep ' mcserv$' > /dev/null; then
            echo "The container has a public key, but your private key ($key) is missing."
            read -rp "Generate a new SSH key? [y/N] " answer
            if [[ ! "$answer" =~ ^[Yy]$ ]]; then
                exit 0
            fi
        fi

        cargo build --release --manifest-path mcserv/Cargo.toml
        docker compose up -d

        if [ ! -f "$key" ]; then
            if ! container_keys | grep ' mcserv$' > /dev/null; then
                echo "No SSH keys found on this machine or in the container, so a new key pair is needed."
            fi
            keygen
        elif ! container_has_key; then
            echo "The container doesn't have your public key, so a new key pair is needed."
            keygen
        fi

        docker compose exec -u mcadmin mcserver bash || true
    elif [ "{{action}}" = "keygen" ]; then
        keygen
    elif [ "{{action}}" = "stop" ]; then
        docker compose stop
    elif [ "{{action}}" = "delete" ]; then
        docker compose down
        rm -f "$key" "$key.pub"
        echo "Removed SSH key pair: $key"
    elif [ "{{action}}" = "build" ]; then
        cargo build --release --manifest-path mcserv/Cargo.toml
        docker compose build
    else
        echo "unknown action: {{action}}"
        exit 1
    fi