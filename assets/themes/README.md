# App theme sources

`gpui-kit/` contains the complete 21-pack, 36-theme catalog from [GPUI Kit v0.10.0](https://github.com/longbridge/gpui-kit/tree/f697c3133d55c64fa8a5b67926147fb3dadd276d/themes), pinned to `f697c3133d55c64fa8a5b67926147fb3dadd276d`. The theme JSON is unmodified, including each pack’s author and upstream URL. See [GPUI Kit’s Apache 2.0 notice](../licenses/gpui-kit-themes.txt) and [Catppuccin’s MIT notice](../licenses/catppuccin.txt).

vside uses GPUI Kit’s theme loader for both UI colors and editor syntax highlighting. Settings list themes by their declared `mode`; Default uses GPUI Kit’s built-in theme for that mode. Where a platform owns the window frame or menu bar, that native chrome follows the selected light/dark mode rather than the custom palette.
