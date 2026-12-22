# The line a shell's startup file runs (`sshure shell-init`), filled in from
# the templates in startup-lines.json: for `shell` (sh, bash, zsh or fish),
# with sshure at `sshure`, and with `wrap` starting an interactive shell
# again inside `sshure wrap`, given the shell's own process id. nushell
# (`nu`) cannot run code a command prints, so it takes the socket alone
# (`sshure session-socket`) and is never wrapped.
# tests/shell_init.rs (`startup_line`) fills them in by the same rule.
{ lib }:
let
  templates = lib.importJSON ./startup-lines.json;
in
{
  sshure,
  shell,
  wrap,
}:
let
  fish = shell == "fish";
  template =
    if shell == "nu" then
      assert !wrap;
      templates.nu
    else if fish then
      templates.fish
    else
      templates.sh;
in
builtins.replaceStrings
  [ "@sshure@" "@shell@" "@wrap@" ]
  [
    sshure
    shell
    (lib.optionalString wrap (if fish then templates.fishWrap else templates.shWrap))
  ]
  template
