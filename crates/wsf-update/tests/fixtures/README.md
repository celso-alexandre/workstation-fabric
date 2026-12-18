# Updater fixtures

Made on 2026-12-18 with minisign 0.12 (Ubuntu 26.04's package, unpacked with
`apt-get download minisign` and `dpkg-deb -x`, not installed), from two throwaway key pairs
made for these tests. Both secret keys and the second public key were deleted; only the
first public key and the signatures are here. No release is signed by these keys.

| File | How it was made |
|---|---|
| `test.pub` | `minisign -G -f -p test.pub -s test.key -c "workstation-fabric test key"` |
| `package.bin` | `printf 'workstation-fabric test package\n' > package.bin`: the bytes every signature here covers |
| `good.minisig` | `minisign -S -s test.key -m package.bin -x good.minisig -t "file:workstation-fabric_0.2.0_x64-setup.exe"` |
| `other-format.minisig` | the same with `-x other-format.minisig -t "file:workstation-fabric-0.2.0-x86_64-pc-windows-msvc.zip"` |
| `other-version.minisig` | the same with `-x other-version.minisig -t "file:workstation-fabric_0.1.9_x64-setup.exe"` |
| `default-comment.minisig` | the same with `-x default-comment.minisig` and without `-t`: minisign's own comment (`timestamp:... file:package.bin hashed`) |
| `legacy.minisig` | the same as `good.minisig` with `-x legacy.minisig -l`: a legacy signature over the bytes, not their hash |
| `odd-comment.minisig` | the same with `-x odd-comment.minisig -t "$(printf 'file:workstation-fabric_0.2.0_x64-setup.exe\342\200\256\033[31m')$(printf 'x%.0s' $(seq 300))"`: a right-to-left override, an escape sequence and 300 more characters after the right name |
| `other-key.minisig` | `minisign -G -f -p other.pub -s other.key -c "workstation-fabric other test key"`, then the same as `good.minisig` with `-s other.key -x other-key.minisig` |

The password was given on standard input (`printf 'pw\npw\n' | minisign -G ...`,
`printf 'pw\n' | minisign -S ...`). Afterwards: `rm test.key other.key other.pub`.
