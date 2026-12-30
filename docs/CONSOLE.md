
### Console history regression (2026-12-30)

The previous history reload path failed a live recall-and-append check. The console
now handles Up/Down through ImGui's input history callback, editing the active buffer
in place. The vendored Rust binding no longer reads internal ImGuiContext layout to
validate editable callback buffers: its pregenerated i686 layout produced a false
assertion and aborted on recall. An i686 ImGui regression test exercises recall and
append; the live main-menu test submitted `help`, closed and reopened the console,
pressed Up, then appended ` xyz`, yielding `help xyz` in
`evidence/fc3_teleport/console-history-fixed-crop.png`. The reopened output showed
the newest lines. Original saves were restored and verified against the backup.
