# quidoc

A small read-only window for reading terminal output in proportional type. Native Wayland and Windows. One process per document, no web engine, no daemon.

> **Slop disclaimer:** This is AI-generated slop written at the account owner's request. It was visually tested under Weston and Hyprland on Linux. CI builds both platforms, tests the parser and renderer, and includes native display smoke tests. Windows display latency has not been measured. Read the code before trusting it.

## Run

```fish
printf '# Heading\n\nText you can actually read.\n' | quidoc
quidoc README.md
ps aux | quidoc -f plain
printf '<h1>Heading</h1><p>Some <em>HTML</em>.</p>\n' | quidoc -f html
```

On Windows PowerShell:

```powershell
'# Heading' | .\quidoc.exe
.\quidoc.exe -f plain .\output.txt
```

Piped stdin renders as bytes arrive, without waiting for EOF. For logs, use `tail -f app.log | quidoc -f plain`. Press End while the pipe is open to follow new output, and scroll up or press Home to stop following. Quidoc keeps the window open at EOF. Markdown and HTML reflow as more input arrives, so a late Markdown link definition can update text already on screen. Quidoc sees only the bytes your command flushes to the pipe.

Input can be UTF-8 or BOM-marked UTF-16. If PowerShell pipes non-ASCII text, use PowerShell 7 or set `$OutputEncoding = [System.Text.UTF8Encoding]::new($false)` in Windows PowerShell 5.1. Regular files, including `< file` redirection, show an initial text preview above 384 KiB while the full document is parsed in the background. The preview cannot open links or load images. Input is limited to 16 MiB; a pipe that exceeds it stops updating and keeps the prefix visible. With no argument and an interactive stdin, quidoc prints an error instead of waiting for input.

`-f markdown` (default) uses GFM: CommonMark plus tables, task lists, bare autolinks, strikethrough, and HTML tag filtering, plus linked footnotes. `-f plain` preserves line breaks and indentation without interpreting markup. `-f html` renders primitive document HTML, including headings, lists, emphasis, tables, quotes, links and preformatted text. It's not a browser: no scripts, document CSS, embedded frames, form actions, or remote fetches. Links with `https:`, `http:`, or `mailto:` only open after a click. Local PNG/JPEG/GIF/WebP images load by default when the path stays within the document directory (or current directory for stdin). Pass `--no-local-images` or set `local_images = false` to show their alt text instead. `--web-images` (or `web_images = true` in the config) also allows HTTPS images, verified with the system trust store. This opt-in contacts the image server. No cookies or referrer are sent, and an HTTPS request may not redirect to HTTP. Both paths start after first text paint and fit the result into a reserved slot so the reading position doesn't jump. Animation is shown as a still. Code is monospaced with no syntax highlighting. Screen reader navigation is not implemented yet.

Drag to select text, double-click to select a word, and press `Ctrl-C` to copy. Wayland copy depends on compositor clipboard support. Open Find with `Ctrl-F` or `/`, type a literal case-sensitive phrase, and press `Enter` for the next match or `Shift-Enter` for the previous one. Search wraps and looks at displayed text instead of Markdown or HTML markup. While Find is open, `Ctrl-R` toggles regular expressions (`[.*]` in the bar), for example `colou?r`, `error|warning`, or `^Error: [0-9]+`. Regex matches stay on one displayed line (soft wrapping does not count) and must highlight at least one character. Patterns support the usual anchors, groups, repeats, alternation, and Unicode-aware `\w`, `\d`, `\s` and case folding. Backreferences, look-around, and `\p{…}` property escapes are not supported. Invalid or too-large patterns are reported in the bar. `Escape` closes Find first. Scroll with the wheel, arrows, `j`/`k`, `Ctrl-D`/`Ctrl-U` (half a window), `Space`/`Shift+Space`, `Page Up`/`Page Down`, or `Home`/`End`. `+` and `-` zoom, `0` resets, and `q` or `Escape` closes the window. Closing the window returns control to the shell; the process does not stay running.

## Install

- **Artifacts:** use a successful [CI run](https://github.com/tuta-amb/quidoc/actions) and download `quidoc-linux-x86_64` or `quidoc-windows-x86_64`. On Linux, `chmod +x quidoc` after extracting, then place it on `PATH`. The Linux artifact is built on Ubuntu 22.04. Use a native build if it's not compatible with your distribution.
- **Source:** `cargo install --path . --locked` from a clone. Or run `cargo build --release --locked` and use `target/release/quidoc` (Linux) or `target\release\quidoc.exe` (Windows). A current stable Rust toolchain is required. Windows uses the MSVC Rust toolchain and Visual Studio C++ build tools. Linux requires an active Wayland session with the Wayland, cursor, and xkbcommon runtime libraries. It doesn't need a GUI toolkit or XWayland.

## Hyprland window swallowing

Run `quidoc README.md` in the foreground from your terminal. With [Hyprland window swallowing](https://wiki.hypr.land/configuring/core/config-options/#misc) enabled, quidoc replaces the terminal tile while you read. Press `q` to close it and return to the same terminal. Quidoc's Wayland app ID is `quidoc`; the swallow regex matches the **terminal's** class, not quidoc's app ID. Run `hyprctl clients` to check the class if yours has a custom name.

For a Lua config (`hyprland.lua`):

```lua
hl.config({
  misc = {
    enable_swallow = true,
    swallow_regex = "^(foot|kitty)$",
  },
})
```

For a Hyprlang config (`hyprland.conf`):

```ini
misc {
    enable_swallow = true
    swallow_regex = ^(foot|kitty)$
}
```

Replace `foot|kitty` with the terminal classes you want to swallow. This is a compositor-wide setting, so other apps started directly from those terminals can swallow them too.

## Style and custom fonts

Copy [sample-config.toml](sample-config.toml) to `$XDG_CONFIG_HOME/quidoc/config.toml` (default: `~/.config/quidoc/config.toml`) or `%APPDATA%\quidoc\config.toml` on Windows. `--config FILE` and `QUIDOC_CONFIG` override the path. Sections and settings you omit keep their defaults. Colors take `#rrggbb`; lengths are logical pixels, `line_height` is a font-size multiplier, and `letter_spacing` is in em. Set `[spacing] measure = 900.0` to give the text column a maximum width of 900 logical pixels at 100% zoom (default: 720). Narrower windows still constrain the column.

For example, to use local copies of all four IBM Plex Sans faces:

```toml
[typography]
family = "IBM Plex Sans"
font_files = [
  "fonts/IBMPlexSans-Regular.ttf",
  "fonts/IBMPlexSans-Bold.ttf",
  "fonts/IBMPlexSans-Italic.ttf",
  "fonts/IBMPlexSans-BoldItalic.ttf",
]
font_size = 18
letter_spacing = 0.015
```

Set `family` to the name inside the font files, not the basename. Use the platform's absolute paths or paths relative to the TOML file. Add `mono_family` if you want a different code font. Relative paths with forward slashes work on Windows. A custom variable font with no separate named instances may not supply every style through the current font matcher; static regular, bold, italic, and bold-italic faces are the safest choice. If visible glyphs are missing from the loaded fonts, quidoc checks for installed fallback fonts after first paint. To show a known script immediately, provide suitable font files. `system_font_fallback = true` scans installed fonts before first paint, which can cost startup time. Color, spacing, and direct font file settings use the same drawing path as the defaults.

## Performance

The goal is under 50 ms from spawn to text pixels, with 100 ms as the upper target for quick input. Quit between runs: there is no warm process. Winit creates the native window; softbuffer presents a CPU-rendered surface (Wayland SHM and Win32), Comrak parses Markdown, and cosmic-text shapes and rasterizes glyphs. The default font files are embedded; only the first part of the document is laid out initially. Very long paragraphs are shaped in chunks. Grapheme clusters stay intact, but wrapping and bidirectional context can change at chunk boundaries. The operating system can still cache the binary and font files across runs.

See [bench/README.md](bench/README.md) for a reproducible pixel test and results. These are not hard real-time guarantees for a busy OS, a different compositor, an uncached machine boot, slow input, or arbitrarily large documents.

## License

The application code is under [the Unlicense](LICENSE). The [bundled fonts](fonts/README.md) have their own SIL Open Font Licenses.
