// Control interface of the WSF display driver. Mirrored by the client in
// crates/wsf-platform. Include <windows.h> and <winioctl.h> first.
#pragma once

// {6E6B2C1B-6D0F-4C35-9B5C-5D3C1E6A7F42}
inline constexpr GUID GUID_DEVINTERFACE_WSF_DISPLAY = {
    0x6e6b2c1b, 0x6d0f, 0x4c35, {0x9b, 0x5c, 0x5d, 0x3c, 0x1e, 0x6a, 0x7f, 0x42}};

// Returned by IOCTL_WSF_DISPLAY_VERSION. Raised on every incompatible change.
#define WSF_DISPLAY_PROTOCOL 1u
#define WSF_DISPLAY_MAX 4u
// The driver removes a display without an add or ping for this long.
#define WSF_DISPLAY_WATCHDOG_MS 5000u

// out: UINT32
#define IOCTL_WSF_DISPLAY_VERSION CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_READ_ACCESS)
// in: WsfDisplayAdd, out: WsfDisplayAdded
#define IOCTL_WSF_DISPLAY_ADD CTL_CODE(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS)
// in: UINT64 key
#define IOCTL_WSF_DISPLAY_REMOVE CTL_CODE(FILE_DEVICE_UNKNOWN, 0x802, METHOD_BUFFERED, FILE_WRITE_ACCESS)
// in: UINT64 key. Keeps the display alive; fails if there is none (add it
// again).
#define IOCTL_WSF_DISPLAY_PING CTL_CODE(FILE_DEVICE_UNKNOWN, 0x803, METHOD_BUFFERED, FILE_WRITE_ACCESS)

// Fixed layout without padding.
struct WsfDisplayAdd
{
    // Identifies the display. Windows restores its place by it.
    UINT64 key;
    UINT32 width;
    UINT32 height;
    UINT32 refresh_mhz;
    // Must be 0.
    UINT32 reserved;
};

// Where Windows put the display, for QueryDisplayConfig.
struct WsfDisplayAdded
{
    UINT32 adapter_low;
    INT32 adapter_high;
    UINT32 target;
    UINT32 reserved;
};

static_assert(sizeof(WsfDisplayAdd) == 24 && sizeof(WsfDisplayAdded) == 16, "part of the interface");
