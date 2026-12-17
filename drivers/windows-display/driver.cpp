// WSF virtual display driver: an indirect display driver (IddCx, user mode)
// whose monitors are added and removed by the wsf process over IOCTLs
// (protocol.h). It only keeps Windows composing the desktop of those
// monitors; wsf captures them like any other monitor.
//
// Derived from Microsoft's IndirectDisplay sample (Windows-driver-samples,
// video/IndirectDisplay), Copyright (c) Microsoft Corporation, licensed under
// the Microsoft Public License, see LICENSE-MS-PL.txt.

#define NOMINMAX
#define WIN32_NO_STATUS
#include <windows.h>
#undef WIN32_NO_STATUS
#include <winioctl.h>
#include <wudfwdm.h>
#include <wdf.h>
#include <iddcx.h>

#include <avrt.h>
#include <d3d11_2.h>
#include <dxgi1_5.h>
#include <wrl.h>

#include <atomic>
#include <memory>
#include <mutex>
#include <new>
#include <vector>

#include "edid.h"
#include "protocol.h"

using Microsoft::WRL::ComPtr;

namespace
{

void FillSignalInfo(DISPLAYCONFIG_VIDEO_SIGNAL_INFO& info, const wsf::Mode& mode, bool monitor)
{
    info.totalSize.cx = info.activeSize.cx = mode.width;
    info.totalSize.cy = info.activeSize.cy = mode.height;
    info.AdditionalSignalInfo.vSyncFreqDivider = monitor ? 0 : 1;
    info.AdditionalSignalInfo.videoStandard = 255;
    info.vSyncFreq.Numerator = mode.refresh_mhz;
    info.vSyncFreq.Denominator = 1000;
    // At most 500'000 * 8192, which fits 32 bits.
    info.hSyncFreq.Numerator = mode.refresh_mhz * mode.height;
    info.hSyncFreq.Denominator = 1000;
    info.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    info.pixelRate = static_cast<UINT64>(mode.width) * mode.height * mode.refresh_mhz / 1000;
}

IDDCX_MONITOR_MODE MonitorMode(const wsf::Mode& mode, IDDCX_MONITOR_MODE_ORIGIN origin)
{
    IDDCX_MONITOR_MODE m = {};
    m.Size = sizeof(m);
    m.Origin = origin;
    FillSignalInfo(m.MonitorVideoSignalInfo, mode, true);
    return m;
}

IDDCX_TARGET_MODE TargetMode(const wsf::Mode& mode)
{
    IDDCX_TARGET_MODE m = {};
    m.Size = sizeof(m);
    FillSignalInfo(m.TargetVideoSignalInfo.targetVideoSignalInfo, mode, false);
    return m;
}

// Takes the composed frames off a monitor's swap chain, so that Windows goes
// on composing. Runs on its own thread until destroyed.
class SwapChainThread
{
  public:
    SwapChainThread(IDDCX_SWAPCHAIN swap_chain, LUID render_adapter, HANDLE frame_available)
        : swap_chain_(swap_chain), render_adapter_(render_adapter), frame_available_(frame_available)
    {
        stop_.Attach(CreateEventW(nullptr, TRUE, FALSE, nullptr));
        if (stop_.IsValid())
        {
            thread_.Attach(CreateThread(nullptr, 0, Run, this, 0, nullptr));
        }
        if (!thread_.IsValid())
        {
            // Windows then makes a new swap chain and tries again.
            WdfObjectDelete(swap_chain_);
        }
    }

    ~SwapChainThread()
    {
        if (thread_.IsValid())
        {
            SetEvent(stop_.Get());
            WaitForSingleObject(thread_.Get(), INFINITE);
        }
    }

    SwapChainThread(const SwapChainThread&) = delete;
    SwapChainThread& operator=(const SwapChainThread&) = delete;

  private:
    static DWORD CALLBACK Run(void* argument)
    {
        auto* self = static_cast<SwapChainThread*>(argument);
        DWORD task = 0;
        const HANDLE priority = AvSetMmThreadCharacteristicsW(L"Distribution", &task);
        // Outlives the swap chain, which was given the device.
        ComPtr<IDXGIDevice> device;
        self->Consume(device);
        // Deleting the swap chain asks Windows for a new one if the monitor
        // is still in use.
        WdfObjectDelete(self->swap_chain_);
        if (priority != nullptr)
        {
            AvRevertMmThreadCharacteristics(priority);
        }
        return 0;
    }

    void Consume(ComPtr<IDXGIDevice>& dxgi_device)
    {
        ComPtr<IDXGIFactory5> factory;
        ComPtr<IDXGIAdapter1> adapter;
        ComPtr<ID3D11Device> device;
        if (FAILED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory))) ||
            FAILED(factory->EnumAdapterByLuid(render_adapter_, IID_PPV_ARGS(&adapter))) ||
            FAILED(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                     nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, nullptr)) ||
            FAILED(device.As(&dxgi_device)))
        {
            return;
        }
        IDARG_IN_SWAPCHAINSETDEVICE set_device = {};
        set_device.pDevice = dxgi_device.Get();
        if (FAILED(IddCxSwapChainSetDevice(swap_chain_, &set_device)))
        {
            return;
        }
        const HANDLE events[] = {stop_.Get(), frame_available_};
        while (WaitForSingleObject(stop_.Get(), 0) == WAIT_TIMEOUT)
        {
            IDARG_OUT_RELEASEANDACQUIREBUFFER buffer = {};
            const HRESULT hr = IddCxSwapChainReleaseAndAcquireBuffer(swap_chain_, &buffer);
            if (hr == E_PENDING)
            {
                // Like the sample, also looks every 16 ms: an event may be
                // missed.
                const DWORD wait = WaitForMultipleObjects(ARRAYSIZE(events), events, FALSE, 16);
                if (wait != WAIT_OBJECT_0 + 1 && wait != WAIT_TIMEOUT)
                {
                    return;
                }
                continue;
            }
            if (FAILED(hr))
            {
                // Abandoned, for example on a mode change.
                return;
            }
            // The driver owns one reference to the surface.
            ComPtr<IDXGIResource> surface;
            surface.Attach(buffer.MetaData.pSurface);
            surface.Reset();
            if (FAILED(IddCxSwapChainFinishedProcessingFrame(swap_chain_)))
            {
                return;
            }
        }
    }

    IDDCX_SWAPCHAIN swap_chain_;
    LUID render_adapter_;
    HANDLE frame_available_;
    Microsoft::WRL::Wrappers::Event stop_;
    Microsoft::WRL::Wrappers::HandleT<Microsoft::WRL::Wrappers::HandleTraits::HANDLENullTraits> thread_;
};

// Context of an IDDCX_MONITOR. Destroyed with it.
struct MonitorContext
{
    wsf::Mode mode{};
    std::unique_ptr<SwapChainThread> swap_chain;
};

struct MonitorContextPointer
{
    MonitorContext* context;
};
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(MonitorContextPointer, GetMonitorContext);

class Device;
struct DeviceContextPointer
{
    Device* device;
};
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DeviceContextPointer, GetDeviceContext);

// The device of this host process. IddCx may report the adapter before the
// call that creates it has returned, so its callback cannot rely on an
// object context set afterwards.
std::atomic<Device*> g_device = nullptr;

struct Display
{
    UINT64 key;
    wsf::Mode mode;
    UINT connector;
    IDDCX_MONITOR monitor;
    WsfDisplayAdded where;
    // Time of the last sign of life of the process that wants it.
    ULONGLONG alive;
};

class Device
{
  public:
    explicit Device(WDFDEVICE device) : device_(device)
    {
        g_device = this;
    }
    ~Device()
    {
        g_device = nullptr;
    }
    Device(const Device&) = delete;
    Device& operator=(const Device&) = delete;

    NTSTATUS Start();
    void Stopped();
    void AdapterFinished(NTSTATUS status);

    NTSTATUS Add(const WsfDisplayAdd& request, WsfDisplayAdded& where);
    NTSTATUS Remove(UINT64 key);
    NTSTATUS Ping(UINT64 key);
    void Watch();
    void Run(bool on);
    void SetTimer(WDFTIMER timer)
    {
        timer_ = timer;
    }

  private:
    NTSTATUS Depart(size_t index);

    WDFDEVICE device_;
    WDFTIMER timer_ = nullptr;
    std::atomic<IDDCX_ADAPTER> adapter_ = nullptr;
    std::atomic<bool> ready_ = false;
    // Held while displays are added and removed, so across IddCx calls. The
    // IddCx callbacks below never take it, because they may run during such a
    // call, and the watchdog never waits for it.
    std::mutex lock_;
    std::vector<Display> displays_;
};

// Same key, same container: Windows sees the same monitor again.
GUID ContainerId(UINT64 key)
{
    // {7B1D5F2E-3C0A-4E57-xxxx-xxxxxxxxxxxx}
    GUID id = {0x7b1d5f2e, 0x3c0a, 0x4e57, {}};
    memcpy(id.Data4, &key, sizeof(key));
    return id;
}

// Never 0, which means "no serial number".
UINT32 SerialNumber(UINT64 key)
{
    // SplitMix64: spreads keys that differ in a few bits.
    key = (key ^ key >> 30) * 0xbf58476d1ce4e5b9;
    key = (key ^ key >> 27) * 0x94d049bb133111eb;
    const auto serial = static_cast<UINT32>(key >> 32 ^ key);
    return serial != 0 ? serial : 1;
}

void Device::AdapterFinished(NTSTATUS status)
{
    if (NT_SUCCESS(status))
    {
        ready_ = true;
    }
    else
    {
        // The framework restarts the device a few times, then gives up.
        WdfDeviceSetFailed(device_, WdfDeviceFailedAttemptRestart);
    }
}

// The device was stopped, and its adapter and monitors with it.
void Device::Stopped()
{
    const std::lock_guard guard(lock_);
    ready_ = false;
    adapter_ = nullptr;
    displays_.clear();
}

NTSTATUS Device::Start()
{
    // The adapter lives until the device is stopped, so also over sleep.
    if (adapter_ != nullptr)
    {
        return STATUS_SUCCESS;
    }
    IDDCX_ENDPOINT_VERSION version = {};
    version.Size = sizeof(version);
    version.MajorVer = 1;

    IDDCX_ADAPTER_CAPS caps = {};
    caps.Size = sizeof(caps);
    caps.MaxMonitorsSupported = WSF_DISPLAY_MAX;
    caps.EndPointDiagnostics.Size = sizeof(caps.EndPointDiagnostics);
    caps.EndPointDiagnostics.GammaSupport = IDDCX_FEATURE_IMPLEMENTATION_NONE;
    caps.EndPointDiagnostics.TransmissionType = IDDCX_TRANSMISSION_TYPE_WIRED_OTHER;
    caps.EndPointDiagnostics.pEndPointFriendlyName = L"Workstation Fabric Display";
    caps.EndPointDiagnostics.pEndPointManufacturerName = L"Workstation Fabric";
    caps.EndPointDiagnostics.pEndPointModelName = L"Virtual Display";
    caps.EndPointDiagnostics.pFirmwareVersion = &version;
    caps.EndPointDiagnostics.pHardwareVersion = &version;

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&attributes);
    IDARG_IN_ADAPTER_INIT in = {};
    in.WdfDevice = device_;
    in.pCaps = &caps;
    in.ObjectAttributes = &attributes;
    IDARG_OUT_ADAPTER_INIT out = {};
    const NTSTATUS status = IddCxAdapterInitAsync(&in, &out);
    if (NT_SUCCESS(status))
    {
        adapter_ = out.AdapterObject;
    }
    return status;
}

NTSTATUS Device::Add(const WsfDisplayAdd& request, WsfDisplayAdded& where)
{
    const wsf::Mode mode{request.width, request.height, request.refresh_mhz};
    if (request.reserved != 0 || !wsf::IsValid(mode))
    {
        return STATUS_INVALID_PARAMETER;
    }
    const std::lock_guard guard(lock_);
    if (!ready_ || adapter_ == nullptr)
    {
        return STATUS_DEVICE_NOT_READY;
    }
    for (size_t i = 0; i < displays_.size(); i++)
    {
        if (displays_[i].key == request.key)
        {
            if (displays_[i].mode == mode)
            {
                displays_[i].alive = GetTickCount64();
                where = displays_[i].where;
                return STATUS_SUCCESS;
            }
            const NTSTATUS departed = Depart(i);
            if (!NT_SUCCESS(departed))
            {
                return departed;
            }
            break;
        }
    }
    UINT connector = 0;
    while (std::any_of(displays_.begin(), displays_.end(), [&](const Display& d) { return d.connector == connector; }))
    {
        connector++;
    }
    if (connector >= WSF_DISPLAY_MAX)
    {
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    auto context = std::make_unique<MonitorContext>();
    context->mode = mode;
    // So that keeping the display cannot fail once Windows has it.
    displays_.reserve(WSF_DISPLAY_MAX);
    wsf::Edid edid = wsf::BuildEdid(SerialNumber(request.key), mode);

    IDDCX_MONITOR_INFO info = {};
    info.Size = sizeof(info);
    info.MonitorType = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
    info.ConnectorIndex = connector;
    info.MonitorDescription.Size = sizeof(info.MonitorDescription);
    info.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    info.MonitorDescription.DataSize = static_cast<UINT>(edid.size());
    info.MonitorDescription.pData = edid.data();
    info.MonitorContainerId = ContainerId(request.key);

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, MonitorContextPointer);
    attributes.EvtCleanupCallback = [](WDFOBJECT object) {
        auto* pointer = GetMonitorContext(object);
        delete pointer->context;
        pointer->context = nullptr;
    };
    IDARG_IN_MONITORCREATE in = {};
    in.ObjectAttributes = &attributes;
    in.pMonitorInfo = &info;
    IDARG_OUT_MONITORCREATE out = {};
    NTSTATUS status = IddCxMonitorCreate(adapter_, &in, &out);
    if (!NT_SUCCESS(status))
    {
        return status;
    }
    GetMonitorContext(out.MonitorObject)->context = context.release();

    IDARG_OUT_MONITORARRIVAL arrival = {};
    status = IddCxMonitorArrival(out.MonitorObject, &arrival);
    if (!NT_SUCCESS(status))
    {
        WdfObjectDelete(out.MonitorObject);
        return status;
    }
    where = {arrival.OsAdapterLuid.LowPart, arrival.OsAdapterLuid.HighPart, arrival.OsTargetId, 0};
    displays_.push_back({request.key, mode, connector, out.MonitorObject, where, GetTickCount64()});
    return STATUS_SUCCESS;
}

// Unplugs a display. IddCx destroys the monitor object and its context. After
// a failure the display stays known, and the watchdog tries again.
NTSTATUS Device::Depart(size_t index)
{
    const NTSTATUS status = IddCxMonitorDeparture(displays_[index].monitor);
    if (NT_SUCCESS(status))
    {
        displays_.erase(displays_.begin() + index);
    }
    else
    {
        displays_[index].alive = 0;
    }
    return status;
}

NTSTATUS Device::Remove(UINT64 key)
{
    const std::lock_guard guard(lock_);
    for (size_t i = 0; i < displays_.size(); i++)
    {
        if (displays_[i].key == key)
        {
            return Depart(i);
        }
    }
    return STATUS_NOT_FOUND;
}

NTSTATUS Device::Ping(UINT64 key)
{
    const std::lock_guard guard(lock_);
    for (Display& display : displays_)
    {
        if (display.key == key)
        {
            display.alive = GetTickCount64();
            return STATUS_SUCCESS;
        }
    }
    return STATUS_NOT_FOUND;
}

// Unplugs each display that nobody asked for lately, so that a process that
// died or hangs leaves no windows on a monitor that nobody shows.
void Device::Watch()
{
    // A display is just being added or removed: look again in a second.
    // Waiting here could block the device from powering down.
    const std::unique_lock guard(lock_, std::try_to_lock);
    if (!guard)
    {
        return;
    }
    const ULONGLONG now = GetTickCount64();
    // Newest first: Windows keeps the arrangement of the others better.
    for (size_t i = displays_.size(); i-- > 0;)
    {
        if (now - displays_[i].alive > WSF_DISPLAY_WATCHDOG_MS)
        {
            (void)Depart(i);
        }
    }
}

// The watchdog runs while the device is powered. Sleep does not count as
// silence.
void Device::Run(bool on)
{
    if (on)
    {
        // Not waited for, like in the watchdog. A display being added gets its
        // own time.
        if (const std::unique_lock guard(lock_, std::try_to_lock); guard)
        {
            for (Display& display : displays_)
            {
                display.alive = GetTickCount64();
            }
        }
        WdfTimerStart(timer_, WDF_REL_TIMEOUT_IN_MS(1000));
    }
    else
    {
        WdfTimerStop(timer_, TRUE);
    }
}

NTSTATUS Handle(Device& device, WDFREQUEST request, ULONG code, size_t& written)
{
    void* in = nullptr;
    void* out = nullptr;
    NTSTATUS status = STATUS_SUCCESS;
    switch (code)
    {
    case IOCTL_WSF_DISPLAY_VERSION:
        status = WdfRequestRetrieveOutputBuffer(request, sizeof(UINT32), &out, nullptr);
        if (NT_SUCCESS(status))
        {
            *static_cast<UINT32*>(out) = WSF_DISPLAY_PROTOCOL;
            written = sizeof(UINT32);
        }
        return status;
    case IOCTL_WSF_DISPLAY_ADD:
        status = WdfRequestRetrieveInputBuffer(request, sizeof(WsfDisplayAdd), &in, nullptr);
        if (NT_SUCCESS(status))
        {
            status = WdfRequestRetrieveOutputBuffer(request, sizeof(WsfDisplayAdded), &out, nullptr);
        }
        if (NT_SUCCESS(status))
        {
            // Input and output share one buffer.
            const WsfDisplayAdd add = *static_cast<const WsfDisplayAdd*>(in);
            WsfDisplayAdded where = {};
            status = device.Add(add, where);
            if (NT_SUCCESS(status))
            {
                *static_cast<WsfDisplayAdded*>(out) = where;
                written = sizeof(where);
            }
        }
        return status;
    case IOCTL_WSF_DISPLAY_REMOVE:
        status = WdfRequestRetrieveInputBuffer(request, sizeof(UINT64), &in, nullptr);
        return NT_SUCCESS(status) ? device.Remove(*static_cast<const UINT64*>(in)) : status;
    case IOCTL_WSF_DISPLAY_PING:
        status = WdfRequestRetrieveInputBuffer(request, sizeof(UINT64), &in, nullptr);
        return NT_SUCCESS(status) ? device.Ping(*static_cast<const UINT64*>(in)) : status;
    default:
        return STATUS_INVALID_DEVICE_REQUEST;
    }
}

} // namespace

EVT_IDD_CX_DEVICE_IO_CONTROL OnDeviceIoControl;
EVT_IDD_CX_ADAPTER_INIT_FINISHED OnAdapterInitFinished;
EVT_IDD_CX_ADAPTER_COMMIT_MODES OnAdapterCommitModes;
EVT_IDD_CX_PARSE_MONITOR_DESCRIPTION OnParseMonitorDescription;
EVT_IDD_CX_MONITOR_GET_DEFAULT_DESCRIPTION_MODES OnMonitorGetDefaultModes;
EVT_IDD_CX_MONITOR_QUERY_TARGET_MODES OnMonitorQueryTargetModes;
EVT_IDD_CX_MONITOR_ASSIGN_SWAPCHAIN OnMonitorAssignSwapChain;
EVT_IDD_CX_MONITOR_UNASSIGN_SWAPCHAIN OnMonitorUnassignSwapChain;
EVT_WDF_DRIVER_DEVICE_ADD OnDeviceAdd;
EVT_WDF_DEVICE_D0_ENTRY OnD0Entry;
EVT_WDF_DEVICE_D0_EXIT OnD0Exit;
EVT_WDF_DEVICE_RELEASE_HARDWARE OnReleaseHardware;
EVT_WDF_TIMER OnWatchdog;
extern "C" DRIVER_INITIALIZE DriverEntry;

_Use_decl_annotations_ void OnDeviceIoControl(WDFDEVICE device, WDFREQUEST request, size_t, size_t, ULONG code)
{
    size_t written = 0;
    NTSTATUS status;
    try
    {
        status = Handle(*GetDeviceContext(device)->device, request, code, written);
    }
    catch (const std::bad_alloc&)
    {
        status = STATUS_NO_MEMORY;
    }
    WdfRequestCompleteWithInformation(request, status, written);
}

_Use_decl_annotations_ NTSTATUS OnAdapterInitFinished(IDDCX_ADAPTER, const IDARG_IN_ADAPTER_INIT_FINISHED* in)
{
    if (Device* device = g_device)
    {
        device->AdapterFinished(in->AdapterInitStatus);
    }
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnAdapterCommitModes(IDDCX_ADAPTER, const IDARG_IN_COMMITMODES*)
{
    // Nothing to configure: each monitor has one mode.
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnParseMonitorDescription(const IDARG_IN_PARSEMONITORDESCRIPTION* in,
                                                          IDARG_OUT_PARSEMONITORDESCRIPTION* out)
{
    const auto mode = wsf::ParseEdid(in->MonitorDescription.pData, in->MonitorDescription.DataSize);
    if (!mode)
    {
        return STATUS_INVALID_PARAMETER;
    }
    out->MonitorModeBufferOutputCount = 1;
    if (in->MonitorModeBufferInputCount == 0)
    {
        // Only the count was asked for.
        return STATUS_SUCCESS;
    }
    in->pMonitorModes[0] = MonitorMode(*mode, IDDCX_MONITOR_MODE_ORIGIN_MONITORDESCRIPTOR);
    out->PreferredMonitorModeIdx = 0;
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnMonitorGetDefaultModes(IDDCX_MONITOR monitor,
                                                         const IDARG_IN_GETDEFAULTDESCRIPTIONMODES* in,
                                                         IDARG_OUT_GETDEFAULTDESCRIPTIONMODES* out)
{
    // Called for monitors without a description; ours have one. The context is
    // missing while IddCxMonitorCreate runs.
    const MonitorContext* context = GetMonitorContext(monitor)->context;
    if (context == nullptr)
    {
        return STATUS_INVALID_DEVICE_STATE;
    }
    out->DefaultMonitorModeBufferOutputCount = 1;
    if (in->DefaultMonitorModeBufferInputCount > 0)
    {
        in->pDefaultMonitorModes[0] =
            MonitorMode(context->mode, IDDCX_MONITOR_MODE_ORIGIN_DRIVER);
        out->PreferredMonitorModeIdx = 0;
    }
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnMonitorQueryTargetModes(IDDCX_MONITOR, const IDARG_IN_QUERYTARGETMODES* in,
                                                          IDARG_OUT_QUERYTARGETMODES* out)
{
    // From the description, like the monitor modes. The monitor's context is
    // not set yet when this is called from IddCxMonitorCreate.
    const auto mode = wsf::ParseEdid(in->MonitorDescription.pData, in->MonitorDescription.DataSize);
    if (!mode)
    {
        return STATUS_INVALID_PARAMETER;
    }
    out->TargetModeBufferOutputCount = 1;
    if (in->TargetModeBufferInputCount > 0)
    {
        in->pTargetModes[0] = TargetMode(*mode);
    }
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnMonitorAssignSwapChain(IDDCX_MONITOR monitor, const IDARG_IN_SETSWAPCHAIN* in)
{
    auto& swap_chain = GetMonitorContext(monitor)->context->swap_chain;
    swap_chain.reset();
    swap_chain.reset(new (std::nothrow)
                         SwapChainThread(in->hSwapChain, in->RenderAdapterLuid, in->hNextSurfaceAvailable));
    if (!swap_chain)
    {
        WdfObjectDelete(in->hSwapChain);
    }
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnMonitorUnassignSwapChain(IDDCX_MONITOR monitor)
{
    GetMonitorContext(monitor)->context->swap_chain.reset();
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnD0Entry(WDFDEVICE device, WDF_POWER_DEVICE_STATE)
{
    Device& self = *GetDeviceContext(device)->device;
    self.Run(true);
    return self.Start();
}

_Use_decl_annotations_ NTSTATUS OnD0Exit(WDFDEVICE device, WDF_POWER_DEVICE_STATE)
{
    GetDeviceContext(device)->device->Run(false);
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ NTSTATUS OnReleaseHardware(WDFDEVICE device, WDFCMRESLIST)
{
    GetDeviceContext(device)->device->Stopped();
    return STATUS_SUCCESS;
}

_Use_decl_annotations_ void OnWatchdog(WDFTIMER timer)
{
    GetDeviceContext(WdfTimerGetParentObject(timer))->device->Watch();
}

_Use_decl_annotations_ NTSTATUS OnDeviceAdd(WDFDRIVER, PWDFDEVICE_INIT init)
{
    if (g_device != nullptr)
    {
        // Installed twice. One device is enough.
        return STATUS_DEVICE_ALREADY_ATTACHED;
    }
    WDF_PNPPOWER_EVENT_CALLBACKS power;
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&power);
    power.EvtDeviceD0Entry = OnD0Entry;
    power.EvtDeviceD0Exit = OnD0Exit;
    power.EvtDeviceReleaseHardware = OnReleaseHardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(init, &power);

    IDD_CX_CLIENT_CONFIG config;
    IDD_CX_CLIENT_CONFIG_INIT(&config);
    config.EvtIddCxDeviceIoControl = OnDeviceIoControl;
    config.EvtIddCxAdapterInitFinished = OnAdapterInitFinished;
    config.EvtIddCxAdapterCommitModes = OnAdapterCommitModes;
    config.EvtIddCxParseMonitorDescription = OnParseMonitorDescription;
    config.EvtIddCxMonitorGetDefaultDescriptionModes = OnMonitorGetDefaultModes;
    config.EvtIddCxMonitorQueryTargetModes = OnMonitorQueryTargetModes;
    config.EvtIddCxMonitorAssignSwapChain = OnMonitorAssignSwapChain;
    config.EvtIddCxMonitorUnassignSwapChain = OnMonitorUnassignSwapChain;
    NTSTATUS status = IddCxDeviceInitConfig(init, &config);
    if (!NT_SUCCESS(status))
    {
        return status;
    }

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, DeviceContextPointer);
    attributes.EvtCleanupCallback = [](WDFOBJECT object) {
        auto* pointer = GetDeviceContext(object);
        delete pointer->device;
        pointer->device = nullptr;
    };
    WDFDEVICE device = nullptr;
    status = WdfDeviceCreate(&init, &attributes, &device);
    if (!NT_SUCCESS(status))
    {
        return status;
    }
    GetDeviceContext(device)->device = new (std::nothrow) Device(device);
    if (GetDeviceContext(device)->device == nullptr)
    {
        return STATUS_NO_MEMORY;
    }
    status = IddCxDeviceInitialize(device);
    if (!NT_SUCCESS(status))
    {
        return status;
    }

    WDF_TIMER_CONFIG timer_config;
    WDF_TIMER_CONFIG_INIT_PERIODIC(&timer_config, OnWatchdog, 1000);
    timer_config.AutomaticSerialization = FALSE;
    WDF_OBJECT_ATTRIBUTES timer_attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&timer_attributes);
    timer_attributes.ParentObject = device;
    WDFTIMER timer = nullptr;
    status = WdfTimerCreate(&timer_config, &timer_attributes, &timer);
    if (!NT_SUCCESS(status))
    {
        return status;
    }
    GetDeviceContext(device)->device->SetTimer(timer);
    return WdfDeviceCreateDeviceInterface(device, &GUID_DEVINTERFACE_WSF_DISPLAY, nullptr);
}

_Use_decl_annotations_ extern "C" NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry_path)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, OnDeviceAdd);
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&attributes);
    return WdfDriverCreate(driver, registry_path, &attributes, &config, WDF_NO_HANDLE);
}
