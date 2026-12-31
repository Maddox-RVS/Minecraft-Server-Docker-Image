[![Docker](https://img.shields.io/badge/docker-%230db7ed.svg?logo=docker&logoColor=white)](https://www.docker.com/)
[![Rust](https://img.shields.io/badge/rust-%23000000.svg?logo=rust&logoColor=white)](https://rust-lang.org/)
[![SSH](https://img.shields.io/badge/ssh-%23000000.svg?logo=openssh&logoColor=white)](https://www.openssh.com/)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

# Minecraft Server Docker Image

A Minecraft server in a Docker container, with a manager that runs in your terminal. Build it with one command, connect with `ssh`, and do everything else with the arrow keys, Enter or your mouse.

![Choosing a Minecraft version and starting the server](assets/start.gif)

## Features

- **Vanilla, Paper and Fabric**, in any Minecraft version they offer. The right Java version is picked for you.
- **Runs in the background.** Closing the manager doesn't stop the server. It restarts after a crash, and comes back after a reboot if it was on.
- **Worlds:** create, upload, download, rename, delete and switch between them.
- **Backups:** by hand or at set times of day, while people keep playing.
- **Plugins and mods:** search, install and update from [Modrinth](https://modrinth.com), or upload your own.
- **Data packs:** from Modrinth or your own, added to new or existing worlds.
- **Players:** whitelist, operators, bans and kicks.
- **Console** with live output and command suggestions.
- **Settings:** difficulty, game mode, server description, server icon, resource pack and more.
- **Daily restarts** with a countdown in the game's chat.
- **Diagnostics:** processor, memory, storage and game speed.
- **File transfers** over SFTP, limited to an upload and a download folder.
- **Logins with an SSH key only.** Password logins are off.

## Contents

- [What you need](#what-you-need)
- [The just commands](#the-just-commands)
- [Setup](#setup)
- [Connecting with SSH](#connecting-with-ssh)
- [Uploading and downloading files](#uploading-and-downloading-files)
- [Using the manager](#using-the-manager)
- [Letting friends join](#letting-friends-join)
- [License](#license)

## What you need

| Program | What it's for |
|---|---|
| [Docker](https://docs.docker.com/engine/install/) | Runs the container |
| [just](https://github.com/casey/just), 1.38 or newer | Runs this project's commands |
| [Cargo](https://rust-lang.org/tools/install/) | Installs `just`. You can skip it if you install `just` another way. |
| [Git](https://git-scm.com/downloads) | Downloads this project. On Windows it also provides Git Bash, which the commands need. |

You also need the OpenSSH tools (`ssh`, `sftp` and `ssh-keygen`). Windows 10 and 11, macOS and most Linux systems already have them.

### 1. Docker

- **Windows:** install [Docker Desktop for Windows](https://docs.docker.com/desktop/setup/install/windows-install/). Docker Engine can't be installed on Windows by itself. Keep the WSL 2 option on, and open Docker Desktop before you use this project.
- **macOS:** install [Docker Desktop for Mac](https://docs.docker.com/desktop/setup/install/mac-install/). Choose the right download for your Mac, Apple silicon or Intel, and open Docker Desktop before you use this project.
- **Linux:** install [Docker Engine](https://docs.docker.com/engine/install/) with the instructions for your distribution, including the Buildx and Compose plugins. Then follow [the steps to use Docker without `sudo`](https://docs.docker.com/engine/install/linux-postinstall/).

To check that it works, run `docker compose version` and `docker info`.

### 2. Cargo

Cargo comes with Rust. Get it from the [Rust download page](https://rust-lang.org/tools/install/):

- **Windows:** download and run `rustup-init.exe`. If it asks for the Visual Studio C++ Build Tools, install those too.
- **macOS and Linux:** run the command shown on that page, then open a new terminal.

You don't need Cargo to build the server. That happens inside Docker.

### 3. just

With Cargo, on every system:

```sh
cargo install just
```

Or with a package manager:

| System | Command |
|---|---|
| Windows | `winget install --id Casey.Just --exact` |
| macOS | `brew install just` |
| Arch Linux | `sudo pacman -S just` |
| Fedora | `sudo dnf install just` |
| Debian, Ubuntu | `sudo apt install just` |

Check the version with `just --version`. Some distributions, such as Ubuntu 24.04, have one that is too old. Use `cargo install just` there.

## The just commands

Run these in the project folder. **On Windows, run them in Git Bash**, not in PowerShell or the Command Prompt.

| Command | What it does |
|---|---|
| `just containerize` | Builds and starts the container. Creates `.env` and your SSH key if they're missing. The same as `just containerize start`. |
| `just containerize build` | Only builds the image. |
| `just containerize stop` | Saves and stops Minecraft, then stops the container. |
| `just containerize enter` | Opens a normal shell inside the container. You rarely need this. |
| `just containerize keygen` | Replaces your SSH key with a new one. |
| `just containerize add-key "<public key>"` | Lets another computer connect. Takes the text of a public key, or the path of a `.pub` file. |
| `just containerize delete` | Removes the container and your SSH key. Your worlds and backups stay. |

## Setup

### 1. Download the project

```sh
git clone https://github.com/Maddox-RVS/Minecraft-Server-Docker-Image.git
cd Minecraft-Server-Docker-Image
```

### 2. Choose your settings (optional)

The settings are in a file named `.env` in the project folder. If there is none, the first start creates one with these values:

| Setting | Default | What it is |
|---|---|---|
| `MINECRAFT_PORT` | `25565` | The port that players join on |
| `SSH_PORT` | `2200` | The port for the manager and file transfers |
| `PACK_PORT` | `25566` | The port that players download an uploaded resource pack from |
| `RAM` | `6G` | The most memory the container can use. Minecraft gets about 75% of it. |
| `TZ` | Your time zone | The time zone for backups and restarts, such as `America/New_York` |

To choose your own values before the first start, copy `.env.example` to `.env` and replace everything in `<>`. To change them later, edit `.env` and run `just containerize` again.

- Set `RAM` lower than the memory your computer has. With Docker Desktop, it also has to fit in the memory that Docker Desktop can use.
- On Windows, the time zone can't always be found. If `.env` says `TZ=UTC`, change it to yours.

### 3. Build and start the container

```sh
just containerize
```

The first build takes a while. After that, you're asked to choose a password for your new SSH key. You type it when you connect.

The key pair is saved in your home folder:

| File | What it is |
|---|---|
| `~/.ssh/mcserv` | The private key. Keep it to yourself. |
| `~/.ssh/mcserv.pub` | The public key |

On Windows, that is `C:\Users\<you>\.ssh\mcserv`.

### Where your data is

The container uses two volumes, which are normal folders in the project folder on your computer:

| Folder | What's in it |
|---|---|
| `mcserver/` | The server, its settings, worlds, plugins and mods |
| `backups/` | The backups of every world |

They stay when the container is stopped, rebuilt or deleted. If you delete the folders themselves, their contents are gone. Stop the container before you copy or change anything in `mcserver/` by hand.

### Updating

```sh
git pull
just containerize
```

This replaces the container. Your worlds, backups and settings are kept, but you get a new SSH key.

## Connecting with SSH

Connecting opens the manager. The first time, `ssh` asks whether you trust the server. Answer `yes`.

If you changed `SSH_PORT`, use that port instead of `2200`. If the server runs on another computer, use its address instead of `localhost`.

### With the key file

**Linux and macOS**, in a terminal:

```sh
ssh -i ~/.ssh/mcserv -p 2200 mcadmin@localhost
```

**Windows**, in PowerShell or Windows Terminal:

```powershell
ssh -i $HOME\.ssh\mcserv -p 2200 mcadmin@localhost
```

### With just `ssh mcserv`

You can save the address, port and key in SSH's config file, so you don't have to type them. First open the file.

**Linux:**

```sh
nano ~/.ssh/config
```

**macOS:**

```sh
touch ~/.ssh/config && open -e ~/.ssh/config
```

**Windows**, in PowerShell:

```powershell
if (!(Test-Path $HOME\.ssh\config)) { New-Item $HOME\.ssh\config }
notepad $HOME\.ssh\config
```

Then add this on every system, and save it:

```
Host mcserv
    HostName localhost
    Port 2200
    User mcadmin
    IdentityFile ~/.ssh/mcserv
    IdentitiesOnly yes

Host mcserv-files
    HostName localhost
    Port 2200
    User files
    IdentityFile ~/.ssh/mcserv
    IdentitiesOnly yes
```

Now this opens the manager:

```sh
ssh mcserv
```

The second entry, `mcserv-files`, is for [file transfers](#uploading-and-downloading-files).

### From another computer

1. On the other computer, create a key with `ssh-keygen -t ed25519`.
2. Copy the text of the `.pub` file it made.
3. On the computer with the server, run `just containerize add-key "<that text>"`.
4. On the other computer, connect with `ssh -p 2200 mcadmin@<address of the server's computer>`.

If you saved that key under another name than the default, add `-i <path to the key file>`.

Added keys are part of the container. Add them again after the container was replaced, for example by an update.

## Uploading and downloading files

Worlds, plugins, mods, packs and pictures go in and out over SFTP. You log in as `files`, with the same key and port as for SSH, and see two folders:

- **`upload`**: put files here, then choose them in the manager. The manager removes an upload once it's imported. With several data packs, plugins or mods, press `A` to import them all at once.
- **`download`**: files you asked for in the manager appear here. They're deleted after about 5 minutes, so copy them to your computer.

### In a terminal, on every system

```sh
sftp -i ~/.ssh/mcserv -P 2200 files@localhost
```

In PowerShell, write the path as `$HOME\.ssh\mcserv`. The `-P` is a capital letter here. If you made the config file above, `sftp mcserv-files` is enough.

| Type this | To do this |
|---|---|
| `put MyWorld.zip upload/` | Upload a file |
| `put -r MyWorld upload/` | Upload a folder |
| `ls download` | See what's ready to download |
| `get download/world.zip` | Download a file |
| `exit` | Disconnect |

Files come from, and go to, the folder you were in when you started `sftp`.

### Windows

File Explorer can't open SFTP. Use [WinSCP](https://winscp.net/eng/download.php):

1. Choose **SFTP** as the file protocol, `localhost` as the host name, `2200` as the port and `files` as the user name.
2. Open **Advanced > SSH > Authentication** and choose `C:\Users\<you>\.ssh\mcserv` as the private key file. If you don't see it, show all files. WinSCP offers to convert the key to its own format. Accept that.
3. Log in, and type your key's password.

### macOS

Finder can't open SFTP. Use [Cyberduck](https://cyberduck.io/download/):

1. Click **Open Connection** and choose **SFTP**.
2. Enter `localhost` as the server, `2200` as the port and `files` as the user name.
3. Choose `~/.ssh/mcserv` as the SSH private key. Press Cmd+Shift+. if you can't see the `.ssh` folder.
4. Connect, and type your key's password.

### Linux

Most file managers, such as Dolphin and GNOME Files, can open SFTP themselves:

1. Unlock your key with `ssh-add ~/.ssh/mcserv`.
2. Type this in the address bar. In GNOME Files, press Ctrl+L first.

```
sftp://files@localhost:2200
```

## Using the manager

### Keys

| Key | What it does |
|---|---|
| Tab, Shift+Tab | Next or previous tab |
| 1 to 8 | Open a tab directly, except from the Console tab |
| Up, Down | Move |
| Enter | Choose |
| Left, Right | Change a value |
| Esc | Go back |
| Q or Ctrl+C | Disconnect. The server keeps running. Use Ctrl+C in the Console tab. |

The mouse works too. The bottom line always shows the keys you can use.

### Your first start

1. In the **Server** tab, choose a **Jar type** and a **Minecraft** version. The newest Vanilla release is selected at first.
2. Choose **Start Server**. It downloads everything and creates a world. By starting a server, you accept the [Minecraft EULA](https://aka.ms/MinecraftEULA).
3. If the Server tab says that the whitelist is on, open the **Players** tab. Add yourself with **Add Player**, or turn the whitelist off.
4. Join in Minecraft with the address `localhost`, or see [Letting friends join](#letting-friends-join).

### The tabs

| Tab | What you do there |
|---|---|
| **Server** | Start, stop and restart. Change the jar type and version. |
| **Console** | See the server's output and type commands. Suggestions appear while you type. Pick one with Up and Down, and press Tab to fill it in. Ctrl+Up and Ctrl+Down (or Ctrl+P and Ctrl+N) bring back earlier commands. |
| **Players** | Turn the whitelist on or off, add players, and make them operators, kick them or ban them. |
| **Worlds** | Create or upload worlds. Press Enter on a world to use, download, rename or delete it, or to change its data packs. |
| **Backups** | Back up now, choose the times for daily backups, and how many to keep. Press Enter on a backup to load, download or delete it. |
| **Plugins** or **Mods** | Search on Modrinth, upload, update, disable and delete. Plugins are for Paper, mods for Fabric. Vanilla has neither, so this tab is hidden. |
| **Settings** | Daily restarts, the server icon, the resource pack and the options of Minecraft itself. The less common ones are under **Advanced**. |
| **Diagnostics** | How busy the computer and the server are. |

### A closer look

**Commands with Tab complete.** Pick a suggestion with Up and Down, and press Tab to fill it in.

![Typing commands in the Console tab with suggestions](assets/console.gif)

**A new world with data packs.** Choose the seed and the type of world, and add data packs from Modrinth.

![Creating a world and adding a data pack to it](assets/worlds.gif)

**Plugins and mods from Modrinth.** The search only shows what works with your version.

![Searching for two plugins and installing them](assets/plugins.gif)

**Backups.** Make one while the server runs, or choose a time for a daily one.

![Making a backup and setting a daily backup time](assets/backups.gif)

### Good to know

- **Some things need the server to be off:** changing plugins or mods, loading a backup, and renaming or deleting the world in use.
- **Most settings need a restart.** Data packs are applied right away, except for some, such as those that change terrain. The manager tells you.
- **Switching the jar type or version** deletes the installed plugins and mods, because they may not work with it. The manager asks first.
- **Opening a world in another version** backs it up first. An older version can damage a world, so the manager warns you.
- **Automatic backups and daily restarts are off** until you add a time. The backups are in the **Backups** tab, the restarts in **Settings**.
- **Backups belong to a world.** The Backups tab shows those of the world in use. If you delete a world, its backups stay until you delete those too.

## Letting friends join

- **On your network:** they join with the local address of the server's computer.
- **Over the internet:** forward `MINECRAFT_PORT` (TCP) in your router to that computer, and give friends your public address. Reserve the computer's local address in the router too, so that it doesn't change.
- **If you uploaded a resource pack:** forward `PACK_PORT` too, and set the pack's address in **Settings** to the one that players join with.
- **Don't forward `SSH_PORT`.** Only you need it.

If you changed `MINECRAFT_PORT`, players add it to the address, such as `play.example.com:25570`. With the server open to the internet, keep the whitelist on.

## License

Copyright (C) 2025-2026 [Maddox-RVS](https://github.com/Maddox-RVS)

You can use, change, share and even sell this project, for anything you like. If you share it, or something based on it:

1. Credit [Maddox-RVS](https://github.com/Maddox-RVS) in your README, with a link to [this project](https://github.com/Maddox-RVS/Minecraft-Server-Docker-Image).
2. Release your project under this same license, with its source code.

This is a summary. The full terms are the [GNU General Public License, version 3](LICENSE), with the credit requirement in [NOTICE](NOTICE).

This project isn't made by or connected to Mojang or Microsoft.
