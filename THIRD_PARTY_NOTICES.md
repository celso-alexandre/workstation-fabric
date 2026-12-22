# Third-party notices

Workstation Fabric is licensed under MIT OR Apache-2.0 (see
[LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)). It includes
the following third-party material, which remains under its own license. Rust crate dependencies are
license-checked by `cargo deny` (see [deny.toml](deny.toml)), and their license texts are in
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

## Chromium key code table

`crates/wsf-core/src/keymap/table.rs` is derived from Chromium's
`ui/events/keycodes/dom/dom_code_data.inc` at commit
`863ae6f44a6d93d0aaa3674b0554f4a9298d5fd1`
(<https://chromium.googlesource.com/chromium/src/+/863ae6f44a6d93d0aaa3674b0554f4a9298d5fd1/ui/events/keycodes/dom/dom_code_data.inc>).

```text
Copyright 2015 The Chromium Authors

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google LLC nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Microsoft IndirectDisplay sample

`drivers/windows-display` (`driver.cpp` and `wsf-display.inf`) is derived from
`video/IndirectDisplay` in Microsoft's Windows-driver-samples
(<https://github.com/microsoft/Windows-driver-samples>), Copyright (c)
Microsoft Corporation. These files are under the Microsoft Public License, in
[drivers/windows-display/LICENSE-MS-PL.txt](drivers/windows-display/LICENSE-MS-PL.txt),
which ships with the driver package.

## PipeWire and libva headers

`crates/wsf-platform/src/spa.rs` and `src/linux/pipewire.rs` declare constants,
structs and functions of PipeWire (<https://pipewire.org>), Copyright 2018 Wim
Taymans. `crates/wsf-platform/src/linux/vaapi.rs` does so for libva
(<https://github.com/intel/libva>), Copyright 2007-2017 Intel Corporation. Both
are under the MIT license:

```text
Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice (including the next
paragraph) shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## NVIDIA Video Codec SDK headers (nv-codec-headers)

`crates/wsf-platform/src/linux/nvenc.rs` declares constants, structs and
functions of `nvEncodeAPI.h` and `dynlink_cuda.h` from nv-codec-headers at tag
`n12.0.16.1`, commit `451da99614412a7f9526ef301a5ee0c7a6f9ad76`
(<https://git.videolan.org/?p=ffmpeg/nv-codec-headers.git>). Both files are
under the MIT license; `nvEncodeAPI.h` with this notice, `dynlink_cuda.h` with
the same text and "Copyright (c) 2016":

```text
Copyright (c) 2010-2022 NVIDIA Corporation

Permission is hereby granted, free of charge, to any person
obtaining a copy of this software and associated documentation
files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use,
copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the software, and to permit persons to whom the
software is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES
OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
OTHER DEALINGS IN THE SOFTWARE.
```

NVIDIA's driver libraries (`libcuda.so.1`, `libnvidia-encode.so.1`) are not
included. They are opened at run time where the driver installed them.

## wlroots virtual keyboard protocol

`crates/wsf-platform/protocols/virtual-keyboard-unstable-v1.xml` is wlroots'
`protocol/virtual-keyboard-unstable-v1.xml`, unchanged, as of commit
`91ef4ce2081fec77d060ce2e9879535697e23b91`
(<https://gitlab.freedesktop.org/wlroots/wlroots/-/blob/91ef4ce2081fec77d060ce2e9879535697e23b91/protocol/virtual-keyboard-unstable-v1.xml>).
`wayland-scanner` generates the Rust interface from it at build time.

```text
Copyright © 2008-2011  Kristian Høgsberg
Copyright © 2010-2013  Intel Corporation
Copyright © 2012-2013  Collabora, Ltd.
Copyright © 2018       Purism SPC

Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice (including the next
paragraph) shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## GPUI text input example

`crates/wsf-app/src/field.rs` and the name field in `crates/wsf-app/src/ui.rs`
adapt the UTF-16 offset conversions, the text replacing and the registering of
the input handler from `examples/input.rs` of the `gpui` crate, version 0.3.0
(<https://github.com/zed-industries/gpui>), Copyright 2022 - 2025 Zed
Industries, Inc., under the Apache License 2.0, whose text is in
[LICENSE-APACHE](LICENSE-APACHE).

## Rust crates under other licenses

`cargo deny` checks the license of every Rust crate against
[deny.toml](deny.toml); a crate outside its list of permissive licenses needs
a per-crate exception there. Of those, the app ships:

- `option-ext` (MPL-2.0), linked unmodified into `wsf-app` on Linux and macOS
  through `dirs` and `zed-font-kit`. Its source is available at
  <https://crates.io/crates/option-ext>.
- `ksni` (Unlicense), the Linux tray icon of `wsf-app`.

## Color themes

`crates/wsf-app/src/appearance.rs` names seven colors for each built-in theme.
Graphite, Black, Midnight, Fabric Light and Paper are this project's own. The
others take their colors from the projects below, all under the MIT license.
No project here made or endorses these adaptations. A color that differs from
its source was changed so that text and status marks can be read on every surface
of the app (4.5 to 1 for text, 3 to 1 for marks).

| Theme | Source and revision | Differs from the source |
|---|---|---|
| Catppuccin Mocha, Latte | [catppuccin/palette](https://github.com/catppuccin/palette) `07d02aa`, Copyright (c) 2021 Catppuccin | Mocha: nothing. Latte: connected (from green), warning (from yellow) |
| Dracula | [dracula/dracula-theme](https://github.com/dracula/dracula-theme) `f7dd2bb`, Copyright (c) 2023 Dracula Theme; the sidebar from [its VS Code theme](https://github.com/dracula/visual-studio-code) | Nothing |
| Everforest Dark | [sainnhe/everforest](https://github.com/sainnhe/everforest) `755cfac`, Copyright (c) 2019 sainnhe | Nothing |
| GitHub Dark, Light | [primer/primitives](https://github.com/primer/primitives) 7.17.1, Copyright (c) 2018 GitHub Inc. | Dark: the accent, connected and warning colors are steps of the color scales, not the text tokens. Light: connected is such a step, warning differs |
| Gruvbox Dark | [morhetz/gruvbox](https://github.com/morhetz/gruvbox) `ef8864b`, by Pavel Pertsev, "MIT/X11" in its README | Nothing |
| Nord | [nordtheme/nord](https://github.com/nordtheme/nord) `1cef716`, Copyright (c) 2016-present Sven Greb | Sidebar (darker than nord0), error (lighter than nord11) |
| One Dark | [atom/atom](https://github.com/atom/atom) `1c3bd35`, Copyright (c) 2011-2022 GitHub Inc. | Text (lighter) |
| Rosé Pine, Dawn | [rose-pine/palette](https://github.com/rose-pine/palette) `92af52b`, Copyright (c) mvllow | Rosé Pine: sidebar. Dawn: accent (from iris), warning (from gold), text (as in earlier versions of the palette) |
| Solarized Dark, Light | [altercation/solarized](https://github.com/altercation/solarized) `62f656a`, Copyright (c) 2011 Ethan Schoonover | Dark: all but the background. Light: all but the background and the sidebar |
| Tokyo Night | [enkia/tokyo-night-vscode-theme](https://github.com/enkia/tokyo-night-vscode-theme) `7c0f11e`, Copyright (c) 2018-present Enkia | Text (the theme's color for variables) |

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
