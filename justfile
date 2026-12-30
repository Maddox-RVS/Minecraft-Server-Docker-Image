# start (default), stop, enter, build, keygen, add-key <public key or file>, delete
[working-directory: '.']
[positional-arguments]
containerize action="start" *args:
    #!/usr/bin/env bash
    set -euo pipefail
    shift

    key="$HOME/.ssh/mcserv"

    # Settings, with defaults for a first run
    if [ ! -f .env ]; then
        printf '%s\n' \
            '# Ports on this machine, change them if something else already uses them' \
            'MINECRAFT_PORT=25565' \
            'SSH_PORT=2200' \
            'PACK_PORT=25566' \
            '' \
            '# The most memory everything in the container can use, Minecraft gets about 75% of it' \
            'RAM=6G' > .env
        echo "Created .env with the default ports and RAM"
    fi
    ssh_port=$(sed -n 's/^SSH_PORT=//p' .env | tail -1 | tr -d "\"' \r")
    ssh_port="${ssh_port:-2200}"

    # Backups and restarts use this machine's time zone
    if ! grep -q '^TZ=' .env; then
        zone=$(readlink -f /etc/localtime 2>/dev/null | sed -n 's|.*/zoneinfo/||p')
        if [ -z "$zone" ]; then
            zone=$(cat /etc/timezone 2>/dev/null || true)
        fi
        if [ -z "$zone" ]; then
            zone=UTC
            echo "Couldn't find this machine's time zone. Set TZ in .env, for example to Europe/London."
        fi
        printf '%s\n' '' '# The time zone for backups and restarts, such as America/New_York' "TZ=$zone" >> .env
    fi
    # The value in .env counts, not one from this shell
    unset TZ

    # Keeps Git Bash on Windows from rewriting paths inside the container
    export MSYS_NO_PATHCONV=1

    is_running() {
        [ -n "$(docker compose ps -q --status running mcserver)" ]
    }

    need_running() {
        if ! is_running; then
            echo "The container isn't running. Start it with: just containerize start"
            exit 1
        fi
    }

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

    # A new container has a new identity. ssh would refuse to connect until the old one is forgotten.
    forget_old_identity() {
        local host="[localhost]:$ssh_port" hosts="$HOME/.ssh/known_hosts" known current
        if [ "$ssh_port" = 22 ]; then
            host="localhost"
        fi
        known=$(ssh-keygen -F "$host" -f "$hosts" 2>/dev/null | awk '$2 == "ssh-ed25519" { print $3 }') || true
        current=$(docker compose exec -T mcserver cat /etc/ssh/ssh_host_ed25519_key.pub | cut -d' ' -f2) || true
        if [ -n "$known" ] && [ -n "$current" ] && ! grep -qxF "$current" <<< "$known"; then
            ssh-keygen -R "$host" -f "$hosts" > /dev/null 2>&1 || true
            echo "This is a new container, so ssh asks once whether you trust it."
        fi
    }

    # Create a new key pair and swap it in for the old one, here and in the container
    keygen() {
        need_running

        echo "Choose a password for the new SSH private key ($key)"
        mkdir -p -m 700 "$HOME/.ssh"
        rm -f "$key.new" "$key.new.pub"
        ssh-keygen -q -t ed25519 -C mcserv -f "$key.new"

        docker compose exec -T mcserver add-key < "$key.new.pub" > /dev/null

        mv "$key.new" "$key"
        mv "$key.new.pub" "$key.pub"
        echo "New SSH key installed."
    }

    # Bind mounts that Docker creates itself would belong to root
    prepare() {
        mkdir -p mcserver backups
        if [ "$(docker info --format '{{{{.MemoryLimit}}' 2>/dev/null)" = "false" ]; then
            echo "Warning: this machine can't limit container memory, so RAM in .env has no effect on the container."
            echo "On a Raspberry Pi, add this to the end of the line in /boot/firmware/cmdline.txt and reboot:"
            echo "  cgroup_enable=memory cgroup_memory=1"
        fi
    }

    if [ "{{action}}" = "start" ]; then
        if [ ! -f "$key" ] && container_keys | grep ' mcserv$' > /dev/null; then
            echo "The container has a public key, but your private key ($key) is missing."
            read -rp "Generate a new SSH key? [y/N] " answer
            if [[ ! "$answer" =~ ^[Yy]$ ]]; then
                exit 0
            fi
        fi

        prepare
        docker compose build

        # Settings or the image changed, so Docker would replace the container
        if is_running && docker compose up -d --dry-run 2>&1 | grep -i 'recreate' > /dev/null; then
            echo "Something changed, so the running container has to be replaced."
            echo "Minecraft saves and stops first. Your worlds, backups and settings are kept, but you'll need a new SSH key."
            read -rp "Continue? [y/N] " answer
            if [[ ! "$answer" =~ ^[Yy]$ ]]; then
                exit 0
            fi
        fi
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
        forget_old_identity

        echo
        echo "The container is running. Manage your server with:"
        echo "  ssh -i $key -p $ssh_port mcadmin@localhost"
        echo "Transfer files (key login, same key):"
        echo "  sftp://files@localhost:$ssh_port"
    elif [ "{{action}}" = "enter" ]; then
        need_running
        docker compose exec -u mcadmin mcserver bash || true
    elif [ "{{action}}" = "keygen" ]; then
        keygen
    elif [ "{{action}}" = "add-key" ]; then
        need_running
        if [ -f "$*" ]; then
            public=$(cat -- "$*")
        else
            public="$*"
        fi
        if [ "$(printf '%s\n' "$public" | grep -c .)" != 1 ] || ! printf '%s\n' "$public" | ssh-keygen -lf - > /dev/null 2>&1 || [[ "$public" == *"PRIVATE KEY"* ]]; then
            echo "That isn't a public key. On the other computer, create one with: ssh-keygen -t ed25519"
            echo "Then run this here with the text of its .pub file: just containerize add-key \"ssh-ed25519 AAAA...\""
            exit 1
        fi
        name=$(printf '%s' "$public" | cut -s -d' ' -f3-)
        if [ "$name" = "mcserv" ] || [ -z "$name" ]; then
            name="added-$(date +%s)"
            public="$(printf '%s' "$public" | cut -d' ' -f1,2) $name"
        fi
        printf '%s\n' "$public" | docker compose exec -T mcserver add-key > /dev/null
        echo "Added. That computer can now connect with: ssh -p $ssh_port mcadmin@<this machine's address>"
    elif [ "{{action}}" = "stop" ]; then
        docker compose stop
    elif [ "{{action}}" = "delete" ]; then
        docker compose down
        rm -f "$key" "$key.pub"
        echo "Removed SSH key pair: $key"
        echo "Your worlds and backups are still in mcserver/ and backups/"
    elif [ "{{action}}" = "build" ]; then
        prepare
        docker compose build
    else
        echo "unknown action: {{action}}"
        exit 1
    fi
