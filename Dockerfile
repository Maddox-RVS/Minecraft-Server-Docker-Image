# Base image
FROM ubuntu:latest

# No interactive prompts
ENV DEBIAN_FRONTEND=noninteractive

# Update container
RUN apt update && apt upgrade -y

# Install dependencies
RUN apt install -y sudo
RUN apt install -y openssh-server
RUN apt install -y fastfetch
RUN apt install -y btop
RUN apt install -y vim
RUN apt install -y tmux
RUN apt install -y curl
RUN apt install -y wget
RUN apt install -y apt-transport-https
RUN apt install -y gpg
RUN apt install -y ca-certificates

# Create mcadmin user
RUN useradd -m -s /bin/bash -G sudo mcadmin
RUN echo "mcadmin:mcadmin" | chpasswd
RUN chown -R mcadmin:mcadmin /home/mcadmin
RUN echo "mcadmin ALL=(ALL) NOPASSWD:ALL" >> /etc/sudoers

# Install termin java SDK versions 8, 17, 21, and 25
RUN wget -qO - https://packages.adoptium.net/artifactory/api/gpg/key/public > /tmp/adoptium.key
RUN gpg --dearmor < /tmp/adoptium.key > /etc/apt/trusted.gpg.d/adoptium.gpg
RUN rm /tmp/adoptium.key
RUN . /etc/os-release && echo "deb https://packages.adoptium.net/artifactory/deb ${VERSION_CODENAME} main" > /etc/apt/sources.list.d/adoptium.list
RUN sudo apt update
RUN sudo apt install -y temurin-8-jdk temurin-17-jdk temurin-21-jdk temurin-25-jdk
RUN rm -rf /var/lib/apt/lists/*

# Install rust
ENV CARGO_HOME=/home/mcadmin/.cargo
ENV RUSTUP_HOME=/home/mcadmin/.rustup
ENV PATH="/home/mcadmin/.cargo/bin:${PATH}"
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
RUN rustup update

# Copy essential config files
COPY /configs/bash/.bashrc /home/mcadmin/.bashrc
RUN sudo chown mcadmin:mcadmin /home/mcadmin/.bashrc

COPY /configs/fastfetch/config.jsonc /home/mcadmin/.config/fastfetch/config.jsonc
COPY /configs/fastfetch/minecraft_logo.ansi /home/mcadmin/.config/fastfetch/minecraft_logo.ansi
RUN sudo chown -R mcadmin:mcadmin /home/mcadmin/.config

# Copy server manager cli
COPY /mcserv/target/release/mcserv /usr/local/bin/mcserv
RUN sudo chown mcadmin:mcadmin /usr/local/bin/mcserv
RUN sudo chmod +x /usr/local/bin/mcserv

# Setup skeleton server
RUN install -d -o mcadmin -g mcadmin /home/mcadmin/mcserver
WORKDIR /home/mcadmin/mcserver

# Configure SSH (key login only, the public key is copied in by 'just containerize')
# Every SSH login gets the mcserv TUI and nothing else, for a shell use 'just containerize' on the host
RUN printf 'PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin no\nForceCommand /usr/local/bin/mcserv\nDisableForwarding yes\n' > /etc/ssh/sshd_config.d/00-mcserv.conf
RUN mkdir -p /run/sshd

# Run sshd in the foreground, which keeps the container running
CMD ["/usr/sbin/sshd", "-D", "-e"]