# sshure

An SSH agent that asks "are you sshure?" before anything uses your keys.

Coding agents, install scripts and editor plugins all run as you, and any
of them can use your SSH agent to push to a repository, log in to a
server or sign a commit. sshure sits in front of OpenSSH's `ssh-agent`
and asks you first, in the terminal the request came from:

```
 ╭─ sshure ─────────────────────────────────────────────────────────────────╮
 │                                                                          │
 │  Allow use of SSH key?                                                   │
 │                                                                          │
 │  Key       demo@laptop  ED25519                                          │
 │            SHA256:3f9aQm1x0pVd2Lr8u7Kc41eZbN6yTqWj5sHgFo0c41e            │
 │                                                                          │
 │  Asked by  git push origin main                                          │
 │            └─ ssh git@example.org "git-receive-pack 'demo/project.git'"  │
 │                                                                          │
 │                        [y] Allow      [n] Refuse                         │
 │                                                                          │
 ╰──────────────────────────────────────────────────────────────────────────╯
```

Press `y` to allow or `n` to refuse. The prompt shows the key and the
commands that asked for it, so you can tell your own `git push` from
something you didn't start.

## Features

- **Asks where you are.** The prompt appears in the terminal the request
  came from, on top of whatever is running there, even vim or another
  full-screen program. Your screen comes back once you answer.
- **Can't be answered for you.** Only keys you type count; pasted text
  and program output don't.
- **Covers more than signing.** Removing keys and locking the agent ask
  too.
- **Works outside terminals.** Desktop apps and background services are
  asked in a desktop window, if you set one up.

## Install

sshure runs on Linux 5.3 or later.

### With Home Manager

Requires Home Manager 26.11 or newer.

1. Add sshure to your flake's inputs:

   ```nix
   inputs.sshure.url = "github:yuxqiu/sshure";
   ```

2. Turn it on:

   ```nix
   imports = [ sshure.homeManagerModules.default ];
   services.sshure = {
     enable = true;
     shellHook = true;   # prompts in every terminal
   };
   ```

3. Switch, then log out and back in.

Turn off any other SSH agent you run; see
[Other SSH agents](docs/guide.md#other-ssh-agents). The
[guide](docs/guide.md) lists the other options.

### Without Nix

See [Setting up sshure without Nix](docs/manual-setup.md).

## Usage

Add your keys with `ssh-add` and use `ssh` and `git` as you normally
would. sshure asks each time a key is used.

If a request was refused and you want to know why:

```sh
journalctl --user -u sshure
```

## What sshure doesn't protect against

sshure stops programs that use your SSH agent the normal way. It can't
stop a program that runs as you and sets out to get around it, for
example by connecting to `ssh-agent` directly or by typing into your
terminal the way `tmux send-keys` can.

## Documentation

- [Guide](docs/guide.md): options, which terminals show prompts, where
  other requests go, and known limitations.
- [Setting up sshure without Nix](docs/manual-setup.md)
- [Development](docs/DEVELOPMENT.md): building, testing and design
  decisions.

## License

MIT, see [LICENSE](LICENSE).
