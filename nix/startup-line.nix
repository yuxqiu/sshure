# The line a shell's startup file runs (`sshure shell-init`), filled in from
# the templates in startup-lines.json: for `shell` (sh, bash, zsh, fish or
# nu), with sshure at `sshure`, and with `wrap` starting an interactive
# shell again inside `sshure wrap`, given the shell's own process id.
# nushell cannot run code a command prints, so its lines act on the record
# `sshure shell-init nu` prints.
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
  kind =
    if shell == "nu" then
      "nu"
    else if shell == "fish" then
      "fish"
    else
      "sh";
in
builtins.replaceStrings
  [ "@sshure@" "@shell@" "@wrap@" ]
  [
    sshure
    shell
    (lib.optionalString wrap templates."${kind}Wrap")
  ]
  templates.${kind}
