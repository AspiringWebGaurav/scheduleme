use crate::power;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use tauri::AppHandle;

static SESSION_LOCKED: AtomicBool = AtomicBool::new(false);
static KERNEL_LOW_MEMORY: AtomicBool = AtomicBool::new(false);
static POWER_SAVER_OVERRIDE: AtomicBool = AtomicBool::new(false);
static WEBVIEW_GPU_FALLBACK: AtomicBool = AtomicBool::new(false);
static LAST_APPLIED_TIER: AtomicU32 = AtomicU32::new(u32::MAX);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WebViewGpuMode {
    FullHardwareAcceleration,
    BalancedLowPowerGpu,
    SoftwareFallback,
}

#[derive(Debug, Clone, Serialize)]
pub struct OsEnvironment {
    pub os_major: u32,
    pub os_minor: u32,
    pub os_build: u32,
    pub supports_eco_qos: bool,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub sse2_supported: bool,
    pub avx_supported: bool,
    pub avx2_supported: bool,
    pub storage_bus: String,
    pub is_ssd: bool,
    pub session_id: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct GpuCapabilities {
    pub gpu_name: String,
    pub gpu_vendor_id: u32,
    pub gpu_vram_mb: u64,
    pub has_hardware_gpu: bool,
    pub is_discrete_gpu: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemResourceSnapshot {
    pub memory_load_pct: u32,
    pub avail_phys_mb: u64,
    pub total_phys_mb: u64,
    pub process_working_set_kb: u64,
    pub process_private_kb: u64,
    pub process_working_set_mb: u64,
    pub process_private_mb: u64,
    pub handle_count: u32,
    pub on_ac_power: bool,
    pub battery_saver: bool,
    pub network_connected: bool,
    pub session_locked: bool,
    pub low_memory_pressure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WorkloadTier {
    ForegroundCritical,
    ArmedStandby,
    ConstrainedStandby,
    IdleStandby,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdaptiveDecision {
    pub tier: WorkloadTier,
    pub high_priority: bool,
    pub below_normal_priority: bool,
    pub eco_qos: bool,
    pub evict_hidden_ui: bool,
    pub defer_background_ota: bool,
    pub ota_interval_secs: u64,
    pub io_buffer_kb: u32,
}

pub fn set_session_locked(locked: bool) {
    SESSION_LOCKED.store(locked, Ordering::SeqCst);
}

pub fn set_kernel_low_memory(low: bool) {
    KERNEL_LOW_MEMORY.store(low, Ordering::SeqCst);
}

pub fn set_power_saver_active(saving: bool) {
    POWER_SAVER_OVERRIDE.store(saving, Ordering::SeqCst);
}

pub fn record_webview_gpu_failure() {
    WEBVIEW_GPU_FALLBACK.store(true, Ordering::SeqCst);
}

pub fn is_webview_gpu_fallback() -> bool {
    WEBVIEW_GPU_FALLBACK.load(Ordering::Acquire)
}

pub fn current_session_id() -> u32 {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        let mut sid = 0u32;
        unsafe {
            let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut sid);
        }
        sid
    }
    #[cfg(not(target_os = "windows"))]
    {
        0
    }
}

#[cfg(target_os = "windows")]
fn detect_physical_cores(logical_fallback: u32) -> u32 {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
    };

    let mut needed: u32 = 0;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            std::ptr::null_mut(),
            &mut needed,
        );
    }
    if needed == 0 {
        return logical_fallback;
    }

    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buf.as_mut_ptr() as *mut _,
            &mut needed,
        )
    };
    if ok == 0 {
        return logical_fallback;
    }

    let mut cores = 0u32;
    let mut offset = 0usize;
    let limit = needed as usize;
    while offset + 8 <= limit {
        let size = u32::from_le_bytes([
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ]) as usize;
        if size == 0 || offset + size > limit {
            break;
        }
        cores += 1;
        offset += size;
    }
    cores.max(1)
}

#[cfg(target_os = "windows")]
fn detect_hardware_gpu() -> (String, u32, u64, bool, bool) {
    use std::ffi::c_void;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: [u32; 2],
        flags: u32,
    }

    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
    const IID_IDXGIFACTORY1: GUID = GUID {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    type CreateDxgiFactory1Fn =
        unsafe extern "system" fn(riid: *const GUID, pp_factory: *mut *mut c_void) -> i32;
    type ReleaseFn = unsafe extern "system" fn(this: *mut c_void) -> u32;
    type EnumAdapters1Fn = unsafe extern "system" fn(
        this: *mut c_void,
        adapter: u32,
        pp_adapter: *mut *mut c_void,
    ) -> i32;
    type GetDesc1Fn =
        unsafe extern "system" fn(this: *mut c_void, p_desc: *mut DxgiAdapterDesc1) -> i32;

    unsafe {
        let module = LoadLibraryA(c"dxgi.dll".as_ptr() as *const u8);
        if module.is_null() {
            return ("Software Display".to_string(), 0, 0, false, false);
        }

        let mut best: Option<(String, u32, u64, bool)> = None;
        if let Some(proc_addr) = GetProcAddress(module, c"CreateDXGIFactory1".as_ptr() as *const u8)
        {
            let create_factory: CreateDxgiFactory1Fn = std::mem::transmute(proc_addr);
            let mut factory: *mut c_void = std::ptr::null_mut();
            if create_factory(&IID_IDXGIFACTORY1, &mut factory) >= 0 && !factory.is_null() {
                let factory_vtable = *(factory as *const *const *const c_void);
                let enum_adapters1: EnumAdapters1Fn =
                    std::mem::transmute(*factory_vtable.add(12));
                let factory_release: ReleaseFn = std::mem::transmute(*factory_vtable.add(2));

                for idx in 0..8u32 {
                    let mut adapter: *mut c_void = std::ptr::null_mut();
                    if enum_adapters1(factory, idx, &mut adapter) < 0 || adapter.is_null() {
                        break;
                    }
                    let adapter_vtable = *(adapter as *const *const *const c_void);
                    let get_desc1: GetDesc1Fn = std::mem::transmute(*adapter_vtable.add(10));
                    let adapter_release: ReleaseFn = std::mem::transmute(*adapter_vtable.add(2));

                    let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
                    if get_desc1(adapter, &mut desc) >= 0 {
                        let is_sw = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                        let name_len = desc
                            .description
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(desc.description.len());
                        let name = String::from_utf16_lossy(&desc.description[..name_len])
                            .trim()
                            .to_string();
                        let vram_mb = (desc.dedicated_video_memory as u64) / (1024 * 1024);

                        if !is_sw && !name.is_empty() {
                            let replace = match &best {
                                None => true,
                                Some((_, _, prev_vram, _)) => vram_mb > *prev_vram,
                            };
                            if replace {
                                best = Some((name, desc.vendor_id, vram_mb, true));
                            }
                        }
                    }
                    let _ = adapter_release(adapter);
                }
                let _ = factory_release(factory);
            }
        }
        let _ = FreeLibrary(module);

        if let Some((name, vendor, vram_mb, hw)) = best {
            // NVIDIA (0x10DE) or dedicated GPU adapters with >= 512MB dedicated VRAM (or AMD 0x1002 dGPUs)
            let discrete = (vendor == 0x10DE || vram_mb >= 512) && vram_mb > 0;
            return (name, vendor, vram_mb, hw, discrete);
        }
    }

    ("Microsoft Basic Render".to_string(), 0, 0, false, false)
}

#[cfg(target_os = "windows")]
fn detect_storage_profile() -> (String, bool) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::IOCTL_STORAGE_QUERY_PROPERTY;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    #[repr(C)]
    struct StoragePropertyQuery {
        property_id: u32,
        query_type: u32,
        additional_parameters: [u8; 1],
    }

    #[repr(C)]
    struct DeviceSeekPenaltyDescriptor {
        version: u32,
        size: u32,
        incurs_seek_penalty: u8,
    }

    let data_dir = crate::db::default_data_dir();
    let drive_letter = data_dir
        .to_string_lossy()
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('C');

    let vol_path: Vec<u16> = format!("\\\\.\\{drive_letter}:\0").encode_utf16().collect();
    let handle = unsafe {
        CreateFileW(
            vol_path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ("Unknown".to_string(), true);
    }

    let mut bus_name = "Unknown".to_string();
    let mut is_ssd = true;

    unsafe {
        let mut dev_buf = [0u8; 256];
        let query_dev = StoragePropertyQuery {
            property_id: 0, // StorageDeviceProperty
            query_type: 0,  // PropertyStandardQuery
            additional_parameters: [0],
        };
        let mut returned = 0u32;
        if DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query_dev as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            dev_buf.as_mut_ptr() as *mut std::ffi::c_void,
            dev_buf.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        ) != 0
            && returned >= 32
        {
            let bus_raw = u32::from_le_bytes([dev_buf[28], dev_buf[29], dev_buf[30], dev_buf[31]]);
            bus_name = match bus_raw {
                17 => "NVMe",
                11 => "SATA",
                10 => "SAS",
                7 => "USB",
                3 => "ATA",
                2 => "ATAPI",
                14 => "Virtual",
                _ => "Storage",
            }
            .to_string();
        }

        let query_seek = StoragePropertyQuery {
            property_id: 7, // StorageDeviceSeekPenaltyProperty
            query_type: 0,
            additional_parameters: [0],
        };
        let mut seek_desc: DeviceSeekPenaltyDescriptor = std::mem::zeroed();
        let mut seek_ret = 0u32;
        if DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query_seek as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            &mut seek_desc as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<DeviceSeekPenaltyDescriptor>() as u32,
            &mut seek_ret,
            std::ptr::null_mut(),
        ) != 0
            && seek_ret >= std::mem::size_of::<DeviceSeekPenaltyDescriptor>() as u32
        {
            is_ssd = seek_desc.incurs_seek_penalty == 0;
        } else if bus_name == "NVMe" {
            is_ssd = true;
        }

        let _ = CloseHandle(handle);
    }

    (bus_name, is_ssd)
}

/// Lazy DXGI hardware adapter probe: only invoked when creating a WebView UI or querying runtime diagnostics
/// (never loads GPU driver DLLs during headless `--autostart` tray standby).
pub fn gpu_capabilities() -> &'static GpuCapabilities {
    static GPU_CAPS: OnceLock<GpuCapabilities> = OnceLock::new();
    GPU_CAPS.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            let (gpu_name, gpu_vendor_id, gpu_vram_mb, has_hardware_gpu, is_discrete_gpu) =
                detect_hardware_gpu();
            GpuCapabilities {
                gpu_name,
                gpu_vendor_id,
                gpu_vram_mb,
                has_hardware_gpu,
                is_discrete_gpu,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            GpuCapabilities {
                gpu_name: "None".to_string(),
                gpu_vendor_id: 0,
                gpu_vram_mb: 0,
                has_hardware_gpu: false,
                is_discrete_gpu: false,
            }
        }
    })
}

/// Queries cached OS version, physical/logical CPU & ISA features, and storage bus once per process.
pub fn os_environment() -> &'static OsEnvironment {
    static OS_ENV: OnceLock<OsEnvironment> = OnceLock::new();
    OS_ENV.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
            use windows_sys::Win32::System::Threading::{
                IsProcessorFeaturePresent, PF_AVX2_INSTRUCTIONS_AVAILABLE,
                PF_AVX_INSTRUCTIONS_AVAILABLE, PF_XMMI64_INSTRUCTIONS_AVAILABLE,
            };

            #[repr(C)]
            struct RtlOsVersionInfoW {
                dw_os_version_info_size: u32,
                dw_major_version: u32,
                dw_minor_version: u32,
                dw_build_number: u32,
                dw_platform_id: u32,
                sz_csd_version: [u16; 128],
            }

            #[link(name = "ntdll")]
            extern "system" {
                fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
            }

            let mut info = RtlOsVersionInfoW {
                dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
            };
            let status = unsafe { RtlGetVersion(&mut info) };
            let (major, minor, build) = if status == 0 {
                (
                    info.dw_major_version,
                    info.dw_minor_version,
                    info.dw_build_number,
                )
            } else {
                (10, 0, 19045)
            };

            let mut sys_info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
            unsafe { GetSystemInfo(&mut sys_info) };
            let logical_cpus = sys_info.dwNumberOfProcessors.max(1);
            let physical_cores = detect_physical_cores(logical_cpus);
            let (sse2_supported, avx_supported, avx2_supported) = unsafe {
                (
                    IsProcessorFeaturePresent(PF_XMMI64_INSTRUCTIONS_AVAILABLE) != 0,
                    IsProcessorFeaturePresent(PF_AVX_INSTRUCTIONS_AVAILABLE) != 0,
                    IsProcessorFeaturePresent(PF_AVX2_INSTRUCTIONS_AVAILABLE) != 0,
                )
            };

            let (storage_bus, is_ssd) = detect_storage_profile();

            OsEnvironment {
                os_major: major,
                os_minor: minor,
                os_build: build,
                supports_eco_qos: build >= 16299,
                physical_cores,
                logical_cpus,
                sse2_supported,
                avx_supported,
                avx2_supported,
                storage_bus,
                is_ssd,
                session_id: current_session_id(),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            OsEnvironment {
                os_major: 0,
                os_minor: 0,
                os_build: 0,
                supports_eco_qos: false,
                physical_cores: 1,
                logical_cpus: 1,
                sse2_supported: false,
                avx_supported: false,
                avx2_supported: false,
                storage_bus: "Unknown".to_string(),
                is_ssd: true,
                session_id: 0,
            }
        }
    })
}

/// Zero-packet OS connectivity probe using WinINet; avoids wasted DNS/TLS timeouts offline.
#[cfg(target_os = "windows")]
pub fn is_network_connected() -> bool {
    use windows_sys::Win32::Networking::WinInet::InternetGetConnectedState;
    let mut flags: u32 = 0;
    unsafe { InternetGetConnectedState(&mut flags, 0) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_network_connected() -> bool {
    true
}

/// Captures live system RAM, power source, battery saver, handle count, and process footprint.
pub fn sample_system_resources() -> SystemResourceSnapshot {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

        let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        let _ = unsafe { GlobalMemoryStatusEx(&mut mem) };
        let memory_load_pct = mem.dwMemoryLoad;
        let avail_phys_mb = mem.ullAvailPhys / (1024 * 1024);
        let total_phys_mb = (mem.ullTotalPhys / (1024 * 1024)).max(1);

        let mut power_status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        let power_ok = unsafe { GetSystemPowerStatus(&mut power_status) != 0 };
        let on_ac_power = !power_ok || power_status.ACLineStatus != 0;
        let battery_saver = (power_ok && power_status.SystemStatusFlag == 1)
            || POWER_SAVER_OVERRIDE.load(Ordering::Relaxed);

        let proc = unsafe { GetCurrentProcess() };
        let mut proc_mem: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        proc_mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = unsafe {
            K32GetProcessMemoryInfo(
                proc,
                &mut proc_mem,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        let working_set_kb = (proc_mem.WorkingSetSize as u64) / 1024;
        let private_kb = (proc_mem.PagefileUsage as u64) / 1024;
        let working_set_mb = working_set_kb / 1024;
        let private_mb = private_kb / 1024;

        let mut handle_count = 0u32;
        let _ = unsafe { GetProcessHandleCount(proc, &mut handle_count) };

        let low_memory_pressure = KERNEL_LOW_MEMORY.load(Ordering::Relaxed)
            || memory_load_pct >= 84
            || (avail_phys_mb > 0 && avail_phys_mb < 512);

        SystemResourceSnapshot {
            memory_load_pct,
            avail_phys_mb,
            total_phys_mb,
            process_working_set_kb: working_set_kb,
            process_private_kb: private_kb,
            process_working_set_mb: working_set_mb,
            process_private_mb: private_mb,
            handle_count,
            on_ac_power,
            battery_saver,
            network_connected: is_network_connected(),
            session_locked: SESSION_LOCKED.load(Ordering::Relaxed),
            low_memory_pressure,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        SystemResourceSnapshot {
            memory_load_pct: 0,
            avail_phys_mb: 4096,
            total_phys_mb: 8192,
            process_working_set_kb: 0,
            process_private_kb: 0,
            process_working_set_mb: 0,
            process_private_mb: 0,
            handle_count: 0,
            on_ac_power: true,
            battery_saver: false,
            network_connected: true,
            session_locked: false,
            low_memory_pressure: false,
        }
    }
}

/// Selects hardware-appropriate WebView2 GPU compositing strategy based on DXGI GPU, power & memory state.
pub fn select_webview_gpu_mode(
    gpu: &GpuCapabilities,
    sys: &SystemResourceSnapshot,
    safe_mode: bool,
    gpu_fallback: bool,
) -> WebViewGpuMode {
    if !gpu.has_hardware_gpu || safe_mode || gpu_fallback {
        return WebViewGpuMode::SoftwareFallback;
    }
    if sys.battery_saver
        || sys.low_memory_pressure
        || gpu.gpu_vram_mb < 512
        || (gpu.is_discrete_gpu && !sys.on_ac_power)
    {
        return WebViewGpuMode::BalancedLowPowerGpu;
    }
    WebViewGpuMode::FullHardwareAcceleration
}

/// Returns adaptive Chromium/WebView2 additional browser flags matching the current hardware strategy.
pub fn webview_gpu_args_for_current_system() -> Option<&'static str> {
    let gpu = gpu_capabilities();
    let sys = sample_system_resources();
    let safe_mode = crate::guardian::is_safe_mode_active();
    let gpu_fallback = is_webview_gpu_fallback();

    match select_webview_gpu_mode(gpu, &sys, safe_mode, gpu_fallback) {
        WebViewGpuMode::FullHardwareAcceleration => {
            Some("--enable-gpu-rasterization --enable-zero-copy --enable-accelerated-2d-canvas")
        }
        WebViewGpuMode::BalancedLowPowerGpu => None,
        WebViewGpuMode::SoftwareFallback => Some("--disable-gpu --disable-gpu-compositing"),
    }
}

/// Returns adaptive file I/O streaming buffer size scaled to storage speed (NVMe SSD vs HDD) & RAM availability.
pub fn recommended_io_buffer_size() -> usize {
    let env = os_environment();
    let sys = sample_system_resources();
    if env.is_ssd && !sys.low_memory_pressure && sys.avail_phys_mb >= 1024 {
        256 * 1024
    } else {
        64 * 1024
    }
}

/// Computes dynamic scheduling, EcoQoS, WebView retention, I/O buffer & OTA policy from workload + OS state.
pub fn compute_adaptive_policy(
    ui_visible: bool,
    timer_armed: bool,
    in_warning: bool,
    safe_mode: bool,
    sys: &SystemResourceSnapshot,
) -> AdaptiveDecision {
    let env = os_environment();
    let io_buffer_kb = if env.is_ssd && !sys.low_memory_pressure && sys.avail_phys_mb >= 1024 {
        256
    } else {
        64
    };

    let tier = if ui_visible || in_warning {
        WorkloadTier::ForegroundCritical
    } else if timer_armed {
        WorkloadTier::ArmedStandby
    } else if sys.low_memory_pressure || sys.battery_saver || sys.session_locked {
        WorkloadTier::ConstrainedStandby
    } else {
        WorkloadTier::IdleStandby
    };

    let eco_supported = env.supports_eco_qos;
    match tier {
        WorkloadTier::ForegroundCritical => AdaptiveDecision {
            tier,
            high_priority: true,
            below_normal_priority: false,
            eco_qos: false,
            evict_hidden_ui: false,
            defer_background_ota: !sys.network_connected || safe_mode,
            ota_interval_secs: 4 * 60 * 60,
            io_buffer_kb,
        },
        WorkloadTier::ArmedStandby => AdaptiveDecision {
            tier,
            high_priority: false,
            below_normal_priority: false,
            eco_qos: false,
            evict_hidden_ui: sys.low_memory_pressure,
            defer_background_ota: !sys.network_connected || sys.battery_saver || safe_mode,
            ota_interval_secs: if sys.battery_saver { 6 * 60 * 60 } else { 4 * 60 * 60 },
            io_buffer_kb,
        },
        WorkloadTier::ConstrainedStandby => AdaptiveDecision {
            tier,
            high_priority: false,
            below_normal_priority: true,
            eco_qos: eco_supported,
            evict_hidden_ui: true,
            defer_background_ota: !sys.network_connected || sys.battery_saver || safe_mode,
            ota_interval_secs: 6 * 60 * 60,
            io_buffer_kb,
        },
        WorkloadTier::IdleStandby => AdaptiveDecision {
            tier,
            high_priority: false,
            below_normal_priority: false,
            eco_qos: eco_supported,
            evict_hidden_ui: false,
            defer_background_ota: !sys.network_connected || safe_mode,
            ota_interval_secs: if sys.on_ac_power { 4 * 60 * 60 } else { 6 * 60 * 60 },
            io_buffer_kb,
        },
    }
}

/// Applies the live adaptive policy to OS scheduling, working-set RAM, and hidden WebView memory cleanly.
pub fn apply_adaptive_policy(
    app: &AppHandle,
    ui_visible: bool,
    timer_armed: bool,
    in_warning: bool,
) -> AdaptiveDecision {
    let sys = sample_system_resources();
    let safe_mode = crate::guardian::is_safe_mode_active();
    let decision = compute_adaptive_policy(ui_visible, timer_armed, in_warning, safe_mode, &sys);

    let tier_code = match decision.tier {
        WorkloadTier::ForegroundCritical => 0,
        WorkloadTier::ArmedStandby => 1,
        WorkloadTier::ConstrainedStandby => 2,
        WorkloadTier::IdleStandby => 3,
    };
    let prev_tier = LAST_APPLIED_TIER.swap(tier_code, Ordering::AcqRel);

    power::set_adaptive_execution_profile(
        decision.high_priority,
        decision.below_normal_priority,
        decision.eco_qos,
    );

    if decision.evict_hidden_ui && !ui_visible {
        crate::windows_ui::evict_hidden_main_window(app);
        power::clear_completed_task_memory();
    } else if !ui_visible && !timer_armed && prev_tier != tier_code {
        power::clear_completed_task_memory();
    } else if !ui_visible && prev_tier != tier_code {
        power::trim_heap_only();
    }

    decision
}
