[working-directory: '.']
containerize action="start":
    #!/usr/bin/env bash
    set -euo pipefail
    
    if [ "{{action}}" = "start" ]; then
        cargo build --release --manifest-path mcserv/Cargo.toml
        docker compose up -d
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