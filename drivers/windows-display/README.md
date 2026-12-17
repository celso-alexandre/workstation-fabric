# Windows virtual display driver

An indirect display driver (IddCx, user mode) that gives Windows extra
monitors without hardware. `wsf` adds and removes them; it captures them like
any other monitor, and shows them on another computer. Derived from
Microsoft's IndirectDisplay sample (Microsoft Public License, see
[LICENSE-MS-PL.txt](LICENSE-MS-PL.txt)).

State: built and its package checked with Microsoft's tools. Never installed,
never loaded.

## Build

```cmd
drivers\windows-display\build.cmd
```

Needs Visual Studio Build Tools 2022 with C++ and the Windows SDK
10.0.26100. The first build downloads Microsoft's driver kit as a NuGet
package (110 MB, pinned by SHA-256) into `target\`. The result is
`target\windows-display\package`: the driver, its INF and an unsigned
catalog. Nothing is installed.

The build also runs `edid_test`, which checks the monitor description the
driver hands to Windows.

## Interface

[protocol.h](protocol.h): one device interface and four requests.

| Request | Effect |
|---|---|
| Version | Protocol version of the driver |
| Add | Plugs in a monitor with one exact mode. Same key and mode: returns the existing one. Same key, other mode: replaces it |
| Remove | Unplugs the monitor of a key |
| Ping | Keeps the monitor of a key alive. Fails if it is gone, so the process knows to add it again |

- At most 4 monitors, 640x480 to 8192x8192, 24 to 500 Hz.
- The key gives the monitor its serial number and container ID, so Windows
  recognizes it and restores its place and windows.
- A monitor without an add or a ping for 5 s is unplugged, so a crashed
  process leaves no invisible monitor behind.
- Interactive users (remote desktop sessions included) may open the device.
  Any of their programs can therefore add or remove virtual monitors, also
  those of another process. It cannot see what is on them through this
  driver.

The driver takes every composed frame and drops it. Encoding or sharing
frames inside the driver would save a capture step and is left for later
([research](../../docs/research/virtual-displays.md#24-can-the-driver-hand-frames-straight-to-our-encoder)).

## Try it on a spare machine or a virtual machine

Never on a computer someone depends on. A faulty display driver can leave it
without a picture; keep remote access or a restore point ready.

1. Turn on test signing in an elevated prompt and restart. Secure Boot must
   be off for this.

   ```cmd
   bcdedit /set testsigning on
   ```

2. Sign the catalog with a test certificate of your own. In an elevated
   PowerShell, in the package folder:

   ```powershell
   $c = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=WSF Test' -CertStoreLocation Cert:\LocalMachine\My
   Export-Certificate -Cert $c -FilePath wsf-test.cer
   Import-Certificate wsf-test.cer -CertStoreLocation Cert:\LocalMachine\Root
   Import-Certificate wsf-test.cer -CertStoreLocation Cert:\LocalMachine\TrustedPublisher
   Set-AuthenticodeSignature wsf-display.cat -Certificate $c -HashAlgorithm SHA256
   ```

3. Create the device and install the driver. `devcon.exe` is in the driver
   kit under `c\tools\10.0.26100.0\x64`.

   ```cmd
   devcon install wsf-display.inf Root\WsfDisplay
   ```

4. Device Manager shows "Workstation Fabric Virtual Display" under Display
   adapters, without a warning sign and without any new monitor.

To remove it, in an elevated prompt:

```cmd
devcon remove Root\WsfDisplay
```

```cmd
pnputil /delete-driver wsf-display.inf /uninstall
```

`pnputil` wants the published name (`oem<n>.inf`); `pnputil /enum-drivers`
lists it. Then turn test signing off and delete both test certificates.

## Not known until it runs

- Whether the display adapter survives sleep and resume without being
  initialized again (the code assumes so).
- Whether Windows keeps the arrangement per key as intended.
- Disabling or removing the device while monitors are being added.
- Whether a connector can be reused at once, as replacing a mode does.
- Whether Windows always takes a monitor's swap chain back before it destroys
  the monitor; the code and Microsoft's sample both rely on it.
- Whether a flood of requests can hold one up long enough (10 s) for Windows
  to restart the driver host.
- Rates above 60 Hz, and sizes above 4096 pixels.
- Whether the three letters WSF in the monitor description belong to another
  vendor in the UEFI registry.

Distribution needs Microsoft's signature; see
[FEASIBILITY.md](../../docs/FEASIBILITY.md#highest-risk-assumptions).
