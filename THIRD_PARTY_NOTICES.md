# Third-party notices

Workstation Fabric is proprietary. It includes the following third-party
material, which remains under its own license. Rust crate dependencies are
listed and license-checked by `cargo deny` (see [deny.toml](deny.toml)).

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
