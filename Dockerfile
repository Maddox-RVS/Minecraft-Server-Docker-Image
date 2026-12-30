# Build the server manager here, so it always matches the processor it runs on. This Debian release
# is older than the Ubuntu below, which the finished program needs to run there.
FROM rust:1-trixie AS builder
ARG TARGETARCH TARGETVARIANT
WORKDIR /build
COPY mcserv/Cargo.toml mcserv/Cargo.lock ./
COPY mcserv/src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked --mount=type=cache,id=mcserv-target-${TARGETARCH}${TARGETVARIANT},target=/build/target \
    cargo build --release --locked && cp target/release/mcserv /usr/local/bin/mcserv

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

# Create mcadmin user (the base image's own user would be in the way of matching your user ID)
RUN userdel -r ubuntu 2>/dev/null || true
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
# Not every processor type has every Temurin version. Ubuntu's own packages fill the gaps, and a
# version that neither has is left out.
RUN set -e; for version in 8 17 21 25; do \
        for package in temurin-$version-jdk openjdk-$version-jre-headless none; do \
            if [ $package = none ]; then echo "Java $version isn't available for this processor"; \
            elif apt-get install --simulate $package > /dev/null 2>&1; then apt install -y $package; break; fi; \
        done; \
    done; \
    ls /usr/lib/jvm/*/bin/java
RUN rm -rf /var/lib/apt/lists/*

# Accented letters and symbols work everywhere
ENV LANG=C.UTF-8

# Copy essential config files
COPY /configs/bash/.bashrc /home/mcadmin/.bashrc
RUN sudo chown mcadmin:mcadmin /home/mcadmin/.bashrc

COPY /configs/fastfetch/config.jsonc /home/mcadmin/.config/fastfetch/config.jsonc
COPY /configs/fastfetch/minecraft_logo.ansi /home/mcadmin/.config/fastfetch/minecraft_logo.ansi
RUN sudo chown -R mcadmin:mcadmin /home/mcadmin/.config

# Setup skeleton server, both folders are volumes on the host
RUN install -d -o mcadmin -g mcadmin /home/mcadmin/mcserver /home/mcadmin/backups
WORKDIR /home/mcadmin/mcserver

# File transfers get their own login, which shares mcadmin's user ID so both can manage the files.
# The folder around upload and download belongs to root, so neither can be renamed or removed.
RUN useradd -M -o -u "$(id -u mcadmin)" -g mcadmin -d / -s /usr/sbin/nologin files
RUN install -d -m 755 /srv/transfer
RUN install -d -o mcadmin -g mcadmin /srv/transfer/upload /srv/transfer/download

# Configure SSH
COPY /configs/ssh/00-mcserv.conf /etc/ssh/sshd_config.d/00-mcserv.conf
RUN mkdir -p /run/sshd && /usr/sbin/sshd -t

# Copy server manager and what starts it
COPY --from=builder /usr/local/bin/mcserv /usr/local/bin/mcserv
COPY --chmod=755 /configs/container/entrypoint.sh /configs/container/add-key /usr/local/bin/

CMD ["/usr/local/bin/entrypoint.sh"]
