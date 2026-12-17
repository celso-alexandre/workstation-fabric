// The monitor description (EDID 1.4) of a virtual display. No Windows
// dependency, so it is tested as an ordinary program (edid_test.cpp).
#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <optional>

namespace wsf
{

struct Mode
{
    uint32_t width;
    uint32_t height;
    uint32_t refresh_mhz;

    bool operator==(const Mode& o) const
    {
        return width == o.width && height == o.height && refresh_mhz == o.refresh_mhz;
    }
};

inline bool IsValid(const Mode& mode)
{
    return mode.width >= 640 && mode.width <= 8192 && mode.height >= 480 && mode.height <= 8192 &&
           mode.refresh_mhz >= 24'000 && mode.refresh_mhz <= 500'000;
}

using Edid = std::array<uint8_t, 128>;

// Start of the manufacturer descriptor that carries the exact mode. The
// standard timing fields stop at 4095 pixels and 655 MHz, below 1440p at
// 165 Hz with blanking.
inline constexpr size_t kModeDescriptor = 90;
inline constexpr uint8_t kModeTag = 0x0f;

inline void PutU32(uint8_t* at, uint32_t value)
{
    for (int i = 0; i < 4; i++)
    {
        at[i] = static_cast<uint8_t>(value >> (8 * i));
    }
}

inline uint32_t GetU32(const uint8_t* at)
{
    return at[0] | at[1] << 8 | at[2] << 16 | static_cast<uint32_t>(at[3]) << 24;
}

// Sum of all bytes is 0 modulo 256.
inline uint8_t Checksum(const uint8_t* edid)
{
    uint8_t sum = 0;
    for (size_t i = 0; i < 127; i++)
    {
        sum = static_cast<uint8_t>(sum + edid[i]);
    }
    return static_cast<uint8_t>(0 - sum);
}

// 18-byte detailed timing with reduced blanking, or false if its fields
// cannot express the mode.
inline bool DetailedTiming(uint8_t* at, const Mode& mode, uint32_t width_mm, uint32_t height_mm)
{
    constexpr uint32_t h_blank = 160, h_front = 48, h_sync = 32;
    constexpr uint32_t v_blank = 46, v_front = 3, v_sync = 5;
    const uint64_t pixels = static_cast<uint64_t>(mode.width + h_blank) * (mode.height + v_blank);
    // In units of 10 kHz.
    const uint64_t clock = (pixels * mode.refresh_mhz / 1000 + 5'000) / 10'000;
    if (clock > 0xffff || mode.width > 4095 || mode.height > 4095)
    {
        return false;
    }
    const auto low = [](uint32_t v) { return static_cast<uint8_t>(v); };
    at[0] = low(static_cast<uint32_t>(clock));
    at[1] = low(static_cast<uint32_t>(clock) >> 8);
    at[2] = low(mode.width);
    at[3] = low(h_blank);
    at[4] = low((mode.width >> 8) << 4 | h_blank >> 8);
    at[5] = low(mode.height);
    at[6] = low(v_blank);
    at[7] = low((mode.height >> 8) << 4 | v_blank >> 8);
    at[8] = low(h_front);
    at[9] = low(h_sync);
    at[10] = low((v_front & 15) << 4 | (v_sync & 15));
    at[11] = 0;
    at[12] = low(width_mm);
    at[13] = low(height_mm);
    at[14] = low((width_mm >> 8) << 4 | (height_mm >> 8 & 15));
    at[15] = 0;
    at[16] = 0;
    // Digital separate sync, horizontal positive, vertical negative.
    at[17] = 0x1a;
    return true;
}

// `serial` tells displays apart; Windows stores the arrangement by it.
inline Edid BuildEdid(uint32_t serial, const Mode& mode)
{
    Edid e{};
    std::fill_n(e.begin() + 1, 6, static_cast<uint8_t>(0xff));
    // "WSF", five bits per letter, big endian.
    constexpr uint32_t vendor = ('W' - '@') << 10 | ('S' - '@') << 5 | ('F' - '@');
    e[8] = static_cast<uint8_t>(vendor >> 8);
    e[9] = static_cast<uint8_t>(vendor & 0xff);
    e[10] = 1;
    PutU32(&e[12], serial);
    e[17] = 2026 - 1990;
    e[18] = 1;
    e[19] = 4;
    // Digital, 8 bits per color, DisplayPort.
    e[20] = 0xa5;
    // 109 dots per inch, like a 27 inch 1440p monitor: Windows suggests
    // 100 % scale for it.
    const uint32_t width_mm = std::min<uint32_t>(mode.width * 254 / 1090, 2550);
    const uint32_t height_mm = std::min<uint32_t>(mode.height * 254 / 1090, 2550);
    e[21] = static_cast<uint8_t>((width_mm + 5) / 10);
    e[22] = static_cast<uint8_t>((height_mm + 5) / 10);
    // Gamma 2.2; sRGB, first timing is the native one.
    e[23] = 120;
    e[24] = 0x06;
    constexpr uint8_t srgb[10] = {0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54};
    std::copy(std::begin(srgb), std::end(srgb), e.begin() + 25);
    // No established timings, no standard timings.
    std::fill_n(e.begin() + 38, 16, static_cast<uint8_t>(0x01));

    // The nearest timing that fits the fields. The driver reports the exact
    // mode itself.
    if (!DetailedTiming(&e[54], mode, width_mm, height_mm) &&
        !DetailedTiming(&e[54], {mode.width, mode.height, 60'000}, width_mm, height_mm))
    {
        DetailedTiming(&e[54], {1920, 1080, 60'000}, width_mm, height_mm);
    }
    // Monitor name, ended by a line feed and padded with spaces.
    constexpr char name[] = "WSF Display\n ";
    static_assert(sizeof(name) == 14, "13 characters");
    e[75] = 0xfc;
    std::copy_n(name, 13, e.begin() + 77);
    e[kModeDescriptor + 3] = kModeTag;
    PutU32(&e[kModeDescriptor + 5], mode.width);
    PutU32(&e[kModeDescriptor + 9], mode.height);
    PutU32(&e[kModeDescriptor + 13], mode.refresh_mhz);
    // Unused descriptor.
    e[108 + 3] = 0x10;
    e[127] = Checksum(e.data());
    return e;
}

// The exact mode of a description made by BuildEdid.
inline std::optional<Mode> ParseEdid(const void* data, size_t size)
{
    if (data == nullptr || size != std::tuple_size_v<Edid>)
    {
        return std::nullopt;
    }
    const auto* e = static_cast<const uint8_t*>(data);
    const uint8_t* at = e + kModeDescriptor;
    if (Checksum(e) != e[127] || at[0] != 0 || at[1] != 0 || at[3] != kModeTag)
    {
        return std::nullopt;
    }
    const Mode mode{GetU32(at + 5), GetU32(at + 9), GetU32(at + 13)};
    return IsValid(mode) ? std::optional<Mode>(mode) : std::nullopt;
}

} // namespace wsf
