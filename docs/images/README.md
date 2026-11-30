# Screenshots

`kettle-hero.png` captures the native macOS 6.0.0 app with the default
`macos-titlebar-style = tabs`. Terminal output is real; test counts depend on
the checkout. The diagram is [terminal-pipeline.svg](terminal-pipeline.svg).

To reproduce the layout in the installed app, save this as `capture.ini` and
launch `kettle --config "$PWD/capture.ini"`:

```ini
theme = TokyoNight Night
background-opacity = 1.0
media-open-mode = lane
preview-lane-side = right
agent-display = true
```

Run `kettle show docs/images/terminal-pipeline.svg --title Pipeline` from the
repository, then open the media shelf from the command palette. A local macOS
build shows no preview, because its media worker is unsigned (see
[From source](../INSTALL.md#from-source)). Size the window to 1380x757 points
and capture it, titlebar included and shadow left out, with the OS screenshot
tool (`screencapture -o -l <window-id>` on macOS).
`--screenshot` renders a synthetic test fixture and does not capture native chrome.
