# vte in bro

vte 0.15.0 as published, with one fix in `Parser::advance_partial_utf8`: a read that ended inside a character could
lose the characters after it (`éa世b` cut after its first byte came out as `é世b`). Both emulators use this copy:
`vt100` (session server, terminal UI, bridge) and `alacritty_terminal` (the desktop window).
