#!/bin/bash
# Prepares the container as root, then hands over to the mcserv service as mcadmin
set -euo pipefail

home=/home/mcadmin

# Take over the user ID of whoever owns the volumes, so the files stay yours on the host
uid=$(stat -c %u "$home/mcserver")
gid=$(stat -c %g "$home/mcserver")
if [ "$uid" -ne 0 ] && [ "$uid" -ne "$(id -u mcadmin)" ]; then
    usermod -o -u "$uid" mcadmin
    usermod -o -u "$uid" files
fi
if [ "$gid" -ne 0 ] && [ "$gid" -ne "$(id -g mcadmin)" ]; then
    groupmod -o -g "$gid" mcadmin
    find "$home" -xdev -exec chown -h mcadmin:mcadmin {} +
fi
for volume in "$home/mcserver" "$home/backups"; do
    if [ "$(stat -c %u "$volume")" -ne "$(id -u mcadmin)" ]; then
        # Docker Desktop and some drives don't keep owners, there it only matters that writing works
        chown mcadmin:mcadmin "$volume" 2>/dev/null || true
    fi
    if ! setpriv --reuid mcadmin --regid mcadmin --init-groups test -w "$volume"; then
        echo "The container can't write to the ${volume##*/} folder. Check its permissions on this machine." >&2
        exit 1
    fi
done
chown mcadmin:mcadmin /srv/transfer/upload /srv/transfer/download

if [ ! -s "$home/.ssh/authorized_keys" ]; then
    echo "No SSH key can log in yet. Allow yours with: docker compose exec mcserver add-key \"<text of your .pub file>\""
fi
/usr/sbin/sshd -D -e &

cd "$home"
export HOME="$home" USER=mcadmin LOGNAME=mcadmin
exec setpriv --reuid mcadmin --regid mcadmin --init-groups /usr/local/bin/mcserv service
