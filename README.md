# Waydrop

Sends files, photos and copied text between your phone and your computer, over your own Wi-Fi.
Nothing goes through a server. Built with [waykit](https://github.com/waycollection/waykit), in Rust,
for Linux on Wayland and for Android.

- Drag files onto its window, or share them to it from any app on the phone.
- The two find each other by themselves. They only trust each other once someone accepted the same
  six digits on both.
- Everything is encrypted (Noise `XX`), and checked when it arrives (BLAKE3). A file that was
  interrupted goes on where it stopped.

It's new: it has been tested with one computer and one phone, with Android 15.

## Build it

It's built beside waykit:

```sh
git clone https://github.com/waycollection/waykit
git clone https://github.com/waycollection/Waydrop
cd Waydrop
./install.sh                 # the computer's side, for you alone, under ~/.local
./crates/phone/run.sh install  # the phone's side, on the phone that's plugged in
```

What the phone's side needs (Rust's Android target, a JDK, and parts of Android's SDK) is at the top
of [waykit/android/apk.sh](https://github.com/waycollection/waykit/blob/main/android/apk.sh).

## Colors

The computer's app is black. To change that, make `~/.config/waykit/theme.toml`:

```toml
theme = "gtk"        # or "qt", "black", "gray", "white"
accent = "#5fe3d6"   # optional
```

Wayemail, Wayplorer, Wayview and Waydrop all use it, and open windows change with it. What else can
be in it is in [waykit's README](https://github.com/waycollection/waykit#colors).

## What's in it

- `crates/link`: finds the other device, pairs with it, and sends files.
- `crates/service`: what both apps do with that.
- `crates/desktop` and `crates/phone`: the apps.

## License

[Mozilla Public License 2.0](LICENSE).
