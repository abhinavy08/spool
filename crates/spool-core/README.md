# spool-wm-core

The platform-independent engine of [Spool](https://github.com/abhinavy08/spool),
a scrolling tiling window manager: the strip of columns, layout, focus,
workspaces, config parsing and session restore. It never touches a real
window; the `spool-wm` crate drives it through the `Platform` trait.

This crate exists so `spool-wm` can be published. It is not meant as a
general-purpose library, and its API may change in any release.

To install the window manager itself:

```sh
cargo install spool-wm
```
