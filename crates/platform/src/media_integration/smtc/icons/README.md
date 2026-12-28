# Taskbar transport icons

These 64×64 RGBA pictures are rendered from the player's Tabler SVGs in
`crates/ui-shell/ui/icons/`, with `currentColor` replaced by the dark-theme
tide colour `#2bb0e6`. Tabler is already named in the player's credits.

After changing a source SVG, render its namesake here with:

```sh
sed 's/currentColor/#2bb0e6/g' crates/ui-shell/ui/icons/NAME.svg \
    | rsvg-convert -w 64 -h 64 -f png \
    -o crates/platform/src/media_integration/smtc/icons/NAME.png
```

`taskbar.rs` embeds the PNGs as Windows icon resources. Keeping the rendered
files in the repository means building the player does not need an SVG
rasterizer.
