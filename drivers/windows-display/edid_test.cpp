// Checks edid.h as an ordinary program. Field positions are from the VESA
// E-EDID standard, release A2 (EDID 1.4).
#include "edid.h"

#include <cstdio>
#include <cstdlib>

#define CHECK(condition)                                                                                               \
    if (!(condition))                                                                                                  \
    {                                                                                                                  \
        std::printf("line %d: %s\n", __LINE__, #condition);                                                            \
        std::exit(1);                                                                                                  \
    }

struct Timing
{
    uint32_t width, height;
    double hz;
};

static Timing FirstTiming(const wsf::Edid& e)
{
    const uint8_t* t = &e[54];
    const uint32_t width = t[2] | (t[4] & 0xf0) << 4, h_blank = t[3] | (t[4] & 0x0f) << 8;
    const uint32_t height = t[5] | (t[7] & 0xf0) << 4, v_blank = t[6] | (t[7] & 0x0f) << 8;
    const double clock = (t[0] | t[1] << 8) * 10'000.0;
    return {width, height, clock / (width + h_blank) / (height + v_blank)};
}

static void RoundTrip(uint32_t width, uint32_t height, uint32_t mhz, Timing expected)
{
    const wsf::Mode mode{width, height, mhz};
    const wsf::Edid e = wsf::BuildEdid(0x12345678, mode);
    uint8_t sum = 0;
    for (const uint8_t b : e)
    {
        sum = static_cast<uint8_t>(sum + b);
    }
    CHECK(sum == 0);
    CHECK(e[0] == 0 && e[1] == 0xff && e[6] == 0xff && e[7] == 0);
    CHECK(e[8] == 0x5e && e[9] == 0x66); // W = 23, S = 19, F = 6
    CHECK(e[12] == 0x78 && e[15] == 0x12);
    const Timing t = FirstTiming(e);
    CHECK(t.width == expected.width && t.height == expected.height);
    CHECK(t.hz > expected.hz - 0.05 && t.hz < expected.hz + 0.05);
    const auto parsed = wsf::ParseEdid(e.data(), e.size());
    CHECK(parsed && *parsed == mode);
}

int main()
{
    RoundTrip(2560, 1440, 60'000, {2560, 1440, 60});
    RoundTrip(2560, 1440, 144'000, {2560, 1440, 144});
    // Above the clock that a timing can hold: described at 60 Hz, exact mode
    // in the manufacturer descriptor.
    RoundTrip(2560, 1440, 165'000, {2560, 1440, 60});
    RoundTrip(3840, 2160, 59'940, {3840, 2160, 59.94});
    RoundTrip(5120, 2880, 60'000, {1920, 1080, 60});
    // A 27 inch 1440p monitor measures about 60 by 34 cm.
    const wsf::Edid e = wsf::BuildEdid(1, {2560, 1440, 60'000});
    CHECK(e[21] == 60 && e[22] == 34);

    CHECK(!wsf::ParseEdid(nullptr, 0));
    CHECK(!wsf::ParseEdid(e.data(), 127));
    for (size_t i = 0; i < e.size(); i++)
    {
        wsf::Edid damaged = e;
        damaged[i] ^= 0x40;
        CHECK(!wsf::ParseEdid(damaged.data(), damaged.size()));
    }
    for (const wsf::Mode bad : {wsf::Mode{639, 480, 60'000}, {8193, 1440, 60'000}, {1920, 1080, 500'001}, {1920, 1080, 0}})
    {
        CHECK(!wsf::IsValid(bad));
        const wsf::Edid b = wsf::BuildEdid(1, bad);
        CHECK(!wsf::ParseEdid(b.data(), b.size()));
    }
    std::puts("edid: ok");
    return 0;
}
