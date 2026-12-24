//! kernel32, advapi32 y bcrypt: enlace estatico (`raw-dylib`, sin bibliotecas de importacion).

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, clippy::upper_case_acronyms, dead_code)]

use super::{BOOL, HANDLE, HMODULE, PSID};
use std::ffi::c_void;

// ---------- constantes ----------
pub const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const GENERIC_ALL: u32 = 0x1000_0000;
pub const SYNCHRONIZE: u32 = 0x0010_0000;
pub const READ_CONTROL: u32 = 0x0002_0000;
pub const WRITE_DAC: u32 = 0x0004_0000;
pub const WRITE_OWNER: u32 = 0x0008_0000;
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
pub const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
pub const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
pub const SECURITY_IDENTIFICATION: u32 = 1 << 16;
pub const PIPE_ACCESS_DUPLEX: u32 = 3;
pub const PIPE_TYPE_BYTE: u32 = 0;
pub const PIPE_READMODE_BYTE: u32 = 0;
pub const PIPE_WAIT: u32 = 0;
pub const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;

pub const ERROR_IO_PENDING: i32 = 997;
pub const ERROR_PIPE_CONNECTED: i32 = 535;
pub const ERROR_BROKEN_PIPE: i32 = 109;
pub const ERROR_NO_DATA: i32 = 232;
pub const ERROR_PIPE_NOT_CONNECTED: i32 = 233;
pub const ERROR_OPERATION_ABORTED: i32 = 995;
pub const ERROR_ALREADY_EXISTS: i32 = 183;
pub const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
pub const ERROR_MORE_DATA: i32 = 234;

pub const WAIT_OBJECT_0: u32 = 0;
pub const WAIT_TIMEOUT: u32 = 258;
pub const WAIT_FAILED: u32 = 0xFFFF_FFFF;
pub const INFINITE: u32 = 0xFFFF_FFFF;
pub const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
pub const TIMER_MODIFY_STATE: u32 = 0x0002;

pub const DUPLICATE_CLOSE_SOURCE: u32 = 1;
pub const DUPLICATE_SAME_ACCESS: u32 = 2;
pub const HANDLE_FLAG_INHERIT: u32 = 1;

pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD: u32 = 0x100;
pub const MEM_COMMIT: u32 = 0x1000;
pub const ERROR_MOD_NOT_FOUND: u32 = 126;
pub const SEC_COMMIT: u32 = 0x0800_0000;
pub const FILE_MAP_WRITE: u32 = 0x0002;
pub const FILE_MAP_READ: u32 = 0x0004;
/// Compartir solo la lectura al abrir un archivo (`CreateFileW`, `dwShareMode`).
pub const FILE_SHARE_READ: u32 = 0x0001;
pub const DRIVE_FIXED: u32 = 3;

pub const PROCESS_TERMINATE: u32 = 0x0001;
pub const PROCESS_DUP_HANDLE: u32 = 0x0040;
pub const PROCESS_SET_INFORMATION: u32 = 0x0200;
pub const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
pub const PROCESS_VM_READ: u32 = 0x0010;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

pub const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
pub const TOKEN_DUPLICATE: u32 = 0x0002;
pub const TOKEN_QUERY: u32 = 0x0008;
pub const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
pub const SE_KERNEL_OBJECT: i32 = 6;
pub const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
/// `SECURITY_DESCRIPTOR` absoluto en 64 bits.
pub const SECURITY_DESCRIPTOR_LEN: usize = 40;
pub const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;
pub const SYSTEM_MANDATORY_LABEL_NO_READ_UP: u32 = 0x2;
pub const SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP: u32 = 0x4;
pub const WinMediumLabelSid: i32 = 67;
pub const WinLowLabelSid: i32 = 66;
pub const SecurityImpersonation: i32 = 2;
pub const TokenImpersonation: i32 = 2;
pub const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
pub const LABEL_SECURITY_INFORMATION: u32 = 0x0000_0010;
pub const EVENT_ALL_ACCESS: u32 = 0x001F_0003;
pub const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
pub const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
pub const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
pub const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
pub const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
pub const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
pub const STILL_ACTIVE: u32 = 259;

pub const IDLE_PRIORITY_CLASS: u32 = 0x40;
pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
pub const NORMAL_PRIORITY_CLASS: u32 = 0x20;

// TOKEN_INFORMATION_CLASS
pub const TokenUser: i32 = 1;
pub const TokenGroups: i32 = 2;
pub const TokenDefaultDacl: i32 = 6;
pub const TokenIntegrityLevel: i32 = 25;
pub const TokenSecurityAttributes: i32 = 39;
pub const TokenIsAppContainer: i32 = 29;

pub const SE_GROUP_INTEGRITY: u32 = 0x20;
pub const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
pub const SE_GROUP_ENABLED: u32 = 0x4;
pub const DISABLE_MAX_PRIVILEGE: u32 = 0x1;

// WELL_KNOWN_SID_TYPE
pub const WinWorldSid: i32 = 1;
pub const WinRestrictedCodeSid: i32 = 18;
pub const WinLocalSystemSid: i32 = 22;
pub const WinCreatorOwnerRightsSid: i32 = 71;
pub const WinBuiltinUsersSid: i32 = 27;
pub const SECURITY_MAX_SID_SIZE: usize = 68;
pub const ACL_REVISION: u32 = 2;

// Job objects
pub const JobObjectBasicUIRestrictions: i32 = 4;
pub const JobObjectExtendedLimitInformation: i32 = 9;
pub const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0008;
pub const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0100;
pub const JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION: u32 = 0x0400;
pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
pub const JOB_OBJECT_UILIMIT_ALL: u32 = 0xFF;

// Atributos de proceso
pub const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;
pub const PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY: usize = 0x0002_0007;
pub const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
pub const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000D;
pub const PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY: usize = 0x0002_000E;
pub const PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY: usize = 0x0002_000F;

// PROCESS_INFORMATION_CLASS (SetProcessInformation)
pub const ProcessPowerThrottling: i32 = 4;
pub const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
pub const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;

// THREAD_INFORMATION_CLASS (SetThreadInformation)
pub const ThreadPowerThrottling: i32 = 3;
pub const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
pub const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;

// PROCESS_MITIGATION_POLICY
pub const ProcessDEPPolicy: i32 = 0;
pub const ProcessASLRPolicy: i32 = 1;
pub const ProcessDynamicCodePolicy: i32 = 2;
pub const ProcessStrictHandleCheckPolicy: i32 = 3;
pub const ProcessSystemCallDisablePolicy: i32 = 4;
pub const ProcessExtensionPointDisablePolicy: i32 = 6;
pub const ProcessControlFlowGuardPolicy: i32 = 7;
pub const ProcessSignaturePolicy: i32 = 8;
pub const ProcessFontDisablePolicy: i32 = 9;
pub const ProcessImageLoadPolicy: i32 = 10;
pub const ProcessChildProcessPolicy: i32 = 13;

pub const LowMemoryResourceNotification: i32 = 0;
pub const GMEM_MOVEABLE: u32 = 0x0002;

pub const MOVEFILE_REPLACE_EXISTING: u32 = 1;
pub const MOVEFILE_WRITE_THROUGH: u32 = 8;

pub const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
pub const RRF_RT_REG_DWORD: u32 = 0x10;

// ---------- estructuras ----------
#[repr(C)]
pub struct OVERLAPPED {
    pub Internal: usize,
    pub InternalHigh: usize,
    pub Offset: u32,
    pub OffsetHigh: u32,
    pub hEvent: HANDLE,
}

#[repr(C)]
pub struct SECURITY_ATTRIBUTES {
    pub nLength: u32,
    pub lpSecurityDescriptor: *mut c_void,
    pub bInheritHandle: BOOL,
}

#[repr(C)]
#[derive(Default)]
pub struct MODULEINFO {
    pub lpBaseOfDll: *mut c_void,
    pub SizeOfImage: u32,
    pub EntryPoint: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
pub struct MEMORY_BASIC_INFORMATION {
    pub BaseAddress: *mut c_void,
    pub AllocationBase: *mut c_void,
    pub AllocationProtect: u32,
    pub PartitionId: u16,
    pub RegionSize: usize,
    pub State: u32,
    pub Protect: u32,
    pub Type: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SID_AND_ATTRIBUTES {
    pub Sid: PSID,
    pub Attributes: u32,
}

#[repr(C)]
pub struct SECURITY_CAPABILITIES {
    pub AppContainerSid: PSID,
    pub Capabilities: *mut SID_AND_ATTRIBUTES,
    pub CapabilityCount: u32,
    pub Reserved: u32,
}

#[repr(C)]
pub struct STARTUPINFOW {
    pub cb: u32,
    pub lpReserved: *mut u16,
    pub lpDesktop: *mut u16,
    pub lpTitle: *mut u16,
    pub dwX: u32,
    pub dwY: u32,
    pub dwXSize: u32,
    pub dwYSize: u32,
    pub dwXCountChars: u32,
    pub dwYCountChars: u32,
    pub dwFillAttribute: u32,
    pub dwFlags: u32,
    pub wShowWindow: u16,
    pub cbReserved2: u16,
    pub lpReserved2: *mut u8,
    pub hStdInput: HANDLE,
    pub hStdOutput: HANDLE,
    pub hStdError: HANDLE,
}

#[repr(C)]
pub struct STARTUPINFOEXW {
    pub StartupInfo: STARTUPINFOW,
    pub lpAttributeList: *mut c_void,
}

#[repr(C)]
pub struct PROCESS_INFORMATION {
    pub hProcess: HANDLE,
    pub hThread: HANDLE,
    pub dwProcessId: u32,
    pub dwThreadId: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    pub PerProcessUserTimeLimit: i64,
    pub PerJobUserTimeLimit: i64,
    pub LimitFlags: u32,
    pub MinimumWorkingSetSize: usize,
    pub MaximumWorkingSetSize: usize,
    pub ActiveProcessLimit: u32,
    pub Affinity: usize,
    pub PriorityClass: u32,
    pub SchedulingClass: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct IO_COUNTERS {
    pub counters: [u64; 6],
}

#[repr(C)]
#[derive(Default)]
pub struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    pub BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    pub IoInfo: IO_COUNTERS,
    pub ProcessMemoryLimit: usize,
    pub JobMemoryLimit: usize,
    pub PeakProcessMemoryUsed: usize,
    pub PeakJobMemoryUsed: usize,
}

#[repr(C)]
#[derive(Default)]
pub struct PROCESS_MEMORY_COUNTERS_EX {
    pub cb: u32,
    pub PageFaultCount: u32,
    pub PeakWorkingSetSize: usize,
    pub WorkingSetSize: usize,
    pub QuotaPeakPagedPoolUsage: usize,
    pub QuotaPagedPoolUsage: usize,
    pub QuotaPeakNonPagedPoolUsage: usize,
    pub QuotaNonPagedPoolUsage: usize,
    pub PagefileUsage: usize,
    pub PeakPagefileUsage: usize,
    pub PrivateUsage: usize,
}

#[repr(C)]
#[derive(Default)]
pub struct MEMORYSTATUSEX {
    pub dwLength: u32,
    pub dwMemoryLoad: u32,
    pub ullTotalPhys: u64,
    pub ullAvailPhys: u64,
    pub ullTotalPageFile: u64,
    pub ullAvailPageFile: u64,
    pub ullTotalVirtual: u64,
    pub ullAvailVirtual: u64,
    pub ullAvailExtendedVirtual: u64,
}

#[repr(C)]
pub struct THREAD_POWER_THROTTLING_STATE {
    pub Version: u32,
    pub ControlMask: u32,
    pub StateMask: u32,
}

#[repr(C)]
pub struct PROCESS_POWER_THROTTLING_STATE {
    pub Version: u32,
    pub ControlMask: u32,
    pub StateMask: u32,
}

#[repr(C)]
pub struct ACL {
    pub AclRevision: u8,
    pub Sbz1: u8,
    pub AclSize: u16,
    pub AceCount: u16,
    pub Sbz2: u16,
}

#[repr(C)]
pub struct TOKEN_DEFAULT_DACL {
    pub DefaultDacl: *mut ACL,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct FILETIME {
    pub dwLowDateTime: u32,
    pub dwHighDateTime: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TIME_ZONE_INFORMATION {
    pub Bias: i32,
    pub StandardName: [u16; 32],
    pub StandardDate: SYSTEMTIME,
    pub StandardBias: i32,
    pub DaylightName: [u16; 32],
    pub DaylightDate: SYSTEMTIME,
    pub DaylightBias: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DYNAMIC_TIME_ZONE_INFORMATION {
    pub Bias: i32,
    pub StandardName: [u16; 32],
    pub StandardDate: SYSTEMTIME,
    pub StandardBias: i32,
    pub DaylightName: [u16; 32],
    pub DaylightDate: SYSTEMTIME,
    pub DaylightBias: i32,
    pub TimeZoneKeyName: [u16; 128],
    pub DynamicDaylightTimeDisabled: u8,
}

pub const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
pub const MUI_LANGUAGE_NAME: u32 = 0x8;

// ---------- funciones ----------
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub safe fn GetCurrentProcess() -> HANDLE;
    pub safe fn GetCurrentProcessId() -> u32;
    pub safe fn GetCurrentThreadId() -> u32;
    pub fn LoadLibraryExW(name: *const u16, file: HANDLE, flags: u32) -> HMODULE;
    pub fn GetModuleHandleW(name: *const u16) -> HMODULE;
    pub fn GetProcAddress(module: HMODULE, name: *const u8) -> *mut c_void;
    pub fn CloseHandle(h: HANDLE) -> BOOL;
    pub fn FreeLibrary(module: HMODULE) -> BOOL;
    pub safe fn SetLastError(code: u32);
    pub fn OutputDebugStringW(text: *const u16);
    pub fn K32GetModuleInformation(process: HANDLE, module: HMODULE, info: *mut MODULEINFO, len: u32) -> BOOL;
    pub fn VirtualProtect(addr: *const c_void, size: usize, protect: u32, old: *mut u32) -> BOOL;
    pub safe fn SetErrorMode(mode: u32) -> u32;
    pub safe fn GetErrorMode() -> u32;
    pub fn GetProcessTimes(p: HANDLE, creation: *mut FILETIME, exit: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> BOOL;
    pub fn QueryProcessCycleTime(p: HANDLE, cycles: *mut u64) -> BOOL;
    pub fn QueryThreadCycleTime(t: HANDLE, cycles: *mut u64) -> BOOL;
    pub fn GetSystemTimes(idle: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> BOOL;
    pub fn GetThreadTimes(t: HANDLE, creation: *mut FILETIME, exit: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> BOOL;
    pub fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        sa: *const SECURITY_ATTRIBUTES,
    ) -> HANDLE;
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const SECURITY_ATTRIBUTES, disposition: u32, flags: u32, template: HANDLE) -> HANDLE;
    pub fn ConnectNamedPipe(h: HANDLE, ov: *mut OVERLAPPED) -> BOOL;
    pub fn ReadFile(h: HANDLE, buf: *mut u8, len: u32, read: *mut u32, ov: *mut OVERLAPPED) -> BOOL;
    pub fn WriteFile(h: HANDLE, buf: *const u8, len: u32, written: *mut u32, ov: *mut OVERLAPPED) -> BOOL;
    pub fn GetOverlappedResult(h: HANDLE, ov: *mut OVERLAPPED, n: *mut u32, wait: BOOL) -> BOOL;
    pub fn CancelIoEx(h: HANDLE, ov: *mut OVERLAPPED) -> BOOL;
    pub fn CreateWaitableTimerExW(sa: *const SECURITY_ATTRIBUTES, name: *const u16, flags: u32, access: u32) -> HANDLE;
    pub fn SetWaitableTimer(timer: HANDLE, due: *const i64, period_ms: i32, routine: *const c_void, arg: *const c_void, resume: BOOL) -> BOOL;
    pub fn CancelWaitableTimer(timer: HANDLE) -> BOOL;
    pub fn CreateEventW(sa: *const SECURITY_ATTRIBUTES, manual: BOOL, initial: BOOL, name: *const u16) -> HANDLE;
    pub fn SetEvent(h: HANDLE) -> BOOL;
    pub fn ResetEvent(h: HANDLE) -> BOOL;
    pub fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    pub fn WaitForMultipleObjects(n: u32, handles: *const HANDLE, all: BOOL, ms: u32) -> u32;
    pub fn DuplicateHandle(src_process: HANDLE, src: HANDLE, dst_process: HANDLE, dst: *mut HANDLE, access: u32, inherit: BOOL, options: u32) -> BOOL;
    pub fn SetHandleInformation(h: HANDLE, mask: u32, flags: u32) -> BOOL;
    pub fn GetHandleInformation(h: HANDLE, flags: *mut u32) -> BOOL;
    pub fn CreateFileMappingW(file: HANDLE, sa: *const SECURITY_ATTRIBUTES, protect: u32, size_high: u32, size_low: u32, name: *const u16) -> HANDLE;
    pub fn MapViewOfFile(h: HANDLE, access: u32, off_high: u32, off_low: u32, size: usize) -> *mut c_void;
    pub fn UnmapViewOfFile(addr: *const c_void) -> BOOL;
    pub fn VirtualQuery(addr: *const c_void, info: *mut MEMORY_BASIC_INFORMATION, len: usize) -> usize;
    pub fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> BOOL;
    pub fn UpdateProcThreadAttribute(list: *mut c_void, flags: u32, attr: usize, value: *const c_void, size: usize, prev: *mut c_void, ret: *mut usize)
    -> BOOL;
    pub fn DeleteProcThreadAttributeList(list: *mut c_void);
    pub fn ResumeThread(h: HANDLE) -> u32;
    pub fn TerminateProcess(h: HANDLE, code: u32) -> BOOL;
    pub fn QueryFullProcessImageNameW(h: HANDLE, flags: u32, name: *mut u16, len: *mut u32) -> BOOL;
    pub fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL;
    pub fn GetProcessId(h: HANDLE) -> u32;
    pub fn CreateJobObjectW(sa: *const SECURITY_ATTRIBUTES, name: *const u16) -> HANDLE;
    pub fn SetInformationJobObject(job: HANDLE, class: i32, info: *const c_void, len: u32) -> BOOL;
    pub fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> BOOL;
    pub fn IsProcessInJob(process: HANDLE, job: HANDLE, result: *mut BOOL) -> BOOL;
    pub fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE;
    pub fn OpenThread(access: u32, inherit: BOOL, tid: u32) -> HANDLE;
    pub fn ReadProcessMemory(process: HANDLE, address: *const c_void, buf: *mut c_void, len: usize, read: *mut usize) -> BOOL;
    pub fn OpenEventW(access: u32, inherit: BOOL, name: *const u16) -> HANDLE;
    pub fn OpenFileMappingW(access: u32, inherit: BOOL, name: *const u16) -> HANDLE;
    pub fn GetAppContainerNamedObjectPath(token: HANDLE, sid: PSID, len: u32, path: *mut u16, needed: *mut u32) -> BOOL;
    pub fn K32GetProcessMemoryInfo(h: HANDLE, counters: *mut PROCESS_MEMORY_COUNTERS_EX, cb: u32) -> BOOL;
    pub fn GlobalMemoryStatusEx(status: *mut MEMORYSTATUSEX) -> BOOL;
    pub fn GetDiskFreeSpaceExW(dir: *const u16, free_to_caller: *mut u64, total: *mut u64, total_free: *mut u64) -> BOOL;
    pub fn CreateMemoryResourceNotification(kind: i32) -> HANDLE;
    pub fn QueryMemoryResourceNotification(h: HANDLE, state: *mut BOOL) -> BOOL;
    pub fn CreateMutexW(sa: *const SECURITY_ATTRIBUTES, owner: BOOL, name: *const u16) -> HANDLE;
    pub fn ReleaseMutex(m: HANDLE) -> BOOL;
    pub fn SetPriorityClass(h: HANDLE, class: u32) -> BOOL;
    pub fn GetCurrentThread() -> HANDLE;
    pub fn SetThreadPriority(h: HANDLE, priority: i32) -> BOOL;
    pub fn SetThreadInformation(h: HANDLE, class: i32, info: *const c_void, size: u32) -> BOOL;
    pub fn GetPriorityClass(h: HANDLE) -> u32;
    pub fn SetProcessInformation(h: HANDLE, class: i32, info: *const c_void, size: u32) -> BOOL;
    pub fn GetProcessMitigationPolicy(h: HANDLE, policy: i32, buf: *mut c_void, len: usize) -> BOOL;
    pub fn GetSystemDirectoryW(buf: *mut u16, len: u32) -> u32;
    pub fn GetDriveTypeW(root: *const u16) -> u32;
    pub fn GlobalAlloc(flags: u32, bytes: usize) -> HANDLE;
    pub fn GlobalLock(h: HANDLE) -> *mut c_void;
    pub fn GlobalUnlock(h: HANDLE) -> BOOL;
    pub fn GlobalSize(h: HANDLE) -> usize;
    pub fn GlobalFree(h: HANDLE) -> HANDLE;
    pub fn LocalFree(h: *mut c_void) -> *mut c_void;
    pub fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> BOOL;
    pub fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> BOOL;
    pub fn MulDiv(a: i32, b: i32, c: i32) -> i32;
    pub fn GetDynamicTimeZoneInformation(tz: *mut DYNAMIC_TIME_ZONE_INFORMATION) -> u32;
    pub fn GetTimeZoneInformationForYear(year: u16, dtzi: *const DYNAMIC_TIME_ZONE_INFORMATION, tzi: *mut TIME_ZONE_INFORMATION) -> BOOL;
    pub fn SystemTimeToTzSpecificLocalTimeEx(tz: *const DYNAMIC_TIME_ZONE_INFORMATION, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> BOOL;
    pub fn TzSpecificLocalTimeToSystemTimeEx(tz: *const DYNAMIC_TIME_ZONE_INFORMATION, local: *const SYSTEMTIME, utc: *mut SYSTEMTIME) -> BOOL;
    pub fn SystemTimeToTzSpecificLocalTime(tz: *const TIME_ZONE_INFORMATION, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> BOOL;
    pub fn TzSpecificLocalTimeToSystemTime(tz: *const TIME_ZONE_INFORMATION, local: *const SYSTEMTIME, utc: *mut SYSTEMTIME) -> BOOL;
    pub fn SystemTimeToFileTime(st: *const SYSTEMTIME, ft: *mut FILETIME) -> BOOL;
    pub fn FileTimeToSystemTime(ft: *const FILETIME, st: *mut SYSTEMTIME) -> BOOL;
    pub fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buf: *mut u16, len: *mut u32) -> BOOL;
}

#[link(name = "avrt", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> HANDLE;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn OpenProcessToken(process: HANDLE, access: u32, token: *mut HANDLE) -> BOOL;
    pub fn GetTokenInformation(token: HANDLE, class: i32, buf: *mut c_void, len: u32, ret: *mut u32) -> BOOL;
    pub fn SetTokenInformation(token: HANDLE, class: i32, buf: *const c_void, len: u32) -> BOOL;
    pub fn DuplicateTokenEx(token: HANDLE, access: u32, sa: *const SECURITY_ATTRIBUTES, level: i32, kind: i32, new_token: *mut HANDLE) -> BOOL;
    pub fn SetThreadToken(thread: *const HANDLE, token: HANDLE) -> BOOL;
    pub fn RevertToSelf() -> BOOL;
    pub fn SetSecurityInfo(handle: HANDLE, kind: i32, info: u32, owner: PSID, group: PSID, dacl: *const ACL, sacl: *const ACL) -> u32;
    pub fn GetSecurityInfo(
        handle: HANDLE,
        kind: i32,
        info: u32,
        owner: *mut PSID,
        group: *mut PSID,
        dacl: *mut *mut ACL,
        sacl: *mut *mut ACL,
        sd: *mut *mut c_void,
    ) -> u32;
    pub fn GetAce(acl: *const ACL, index: u32, ace: *mut *mut c_void) -> BOOL;
    pub fn CreateRestrictedToken(
        token: HANDLE,
        flags: u32,
        disable_count: u32,
        disable: *const SID_AND_ATTRIBUTES,
        delete_count: u32,
        delete: *const c_void,
        restrict_count: u32,
        restrict: *const SID_AND_ATTRIBUTES,
        new_token: *mut HANDLE,
    ) -> BOOL;
    pub fn IsTokenRestricted(token: HANDLE) -> BOOL;
    pub fn CreateProcessAsUserW(
        token: HANDLE,
        app: *const u16,
        cmd: *mut u16,
        psa: *const SECURITY_ATTRIBUTES,
        tsa: *const SECURITY_ATTRIBUTES,
        inherit: BOOL,
        flags: u32,
        env: *const c_void,
        cwd: *const u16,
        si: *const STARTUPINFOW,
        pi: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    pub fn CreateWellKnownSid(kind: i32, domain: PSID, sid: PSID, size: *mut u32) -> BOOL;
    pub fn EqualSid(a: PSID, b: PSID) -> BOOL;
    pub fn GetLengthSid(sid: PSID) -> u32;
    pub fn IsValidSid(sid: PSID) -> BOOL;
    pub fn GetSidSubAuthorityCount(sid: PSID) -> *mut u8;
    pub fn GetSidSubAuthority(sid: PSID, n: u32) -> *mut u32;
    pub fn FreeSid(sid: PSID) -> *mut c_void;
    pub fn InitializeAcl(acl: *mut ACL, len: u32, revision: u32) -> BOOL;
    pub fn AddAccessAllowedAce(acl: *mut ACL, revision: u32, mask: u32, sid: PSID) -> BOOL;
    pub fn AddAccessAllowedAceEx(acl: *mut ACL, revision: u32, flags: u32, mask: u32, sid: PSID) -> BOOL;
    pub fn AddMandatoryAce(acl: *mut ACL, revision: u32, flags: u32, policy: u32, sid: PSID) -> BOOL;
    pub fn InitializeSecurityDescriptor(sd: *mut c_void, revision: u32) -> BOOL;
    pub fn SetSecurityDescriptorDacl(sd: *mut c_void, present: BOOL, dacl: *const ACL, defaulted: BOOL) -> BOOL;
    pub fn SetSecurityDescriptorOwner(sd: *mut c_void, owner: PSID, defaulted: BOOL) -> BOOL;
    pub fn SetSecurityDescriptorSacl(sd: *mut c_void, present: BOOL, sacl: *const ACL, defaulted: BOOL) -> BOOL;
    pub fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
}

/// `OSVERSIONINFOW`.
#[repr(C)]
pub struct OSVERSIONINFOW {
    pub dwOSVersionInfoSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformId: u32,
    pub szCSDVersion: [u16; 128],
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// La version real (`GetVersionEx` miente segun el manifiesto).
    pub fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    pub fn NtCreateLowBoxToken(
        token: *mut HANDLE,
        existing: HANDLE,
        access: u32,
        attrs: *const OBJECT_ATTRIBUTES,
        package: PSID,
        cap_count: u32,
        caps: *const SID_AND_ATTRIBUTES,
        handle_count: u32,
        handles: *const HANDLE,
    ) -> i32;
    pub fn NtCreateDirectoryObject(dir: *mut HANDLE, access: u32, attrs: *const OBJECT_ATTRIBUTES) -> i32;
    pub fn NtCreateSymbolicLinkObject(link: *mut HANDLE, access: u32, attrs: *const OBJECT_ATTRIBUTES, target: *const UNICODE_STRING) -> i32;
}

/// `UNICODE_STRING` (longitudes en bytes).
#[repr(C)]
pub struct UNICODE_STRING {
    pub Length: u16,
    pub MaximumLength: u16,
    pub Buffer: *const u16,
}

/// `OBJECT_ATTRIBUTES`.
#[repr(C)]
pub struct OBJECT_ATTRIBUTES {
    pub Length: u32,
    pub RootDirectory: HANDLE,
    pub ObjectName: *const UNICODE_STRING,
    pub Attributes: u32,
    pub SecurityDescriptor: *const c_void,
    pub SecurityQualityOfService: *const c_void,
}
pub const OBJ_CASE_INSENSITIVE: u32 = 0x40;
pub const DIRECTORY_ALL_ACCESS: u32 = 0x000F_000F;
/// Herencia de un ACE: a objetos y contenedores hijos, sin aplicarse al propio.
pub const OBJECT_INHERIT_ACE: u32 = 0x1;
pub const CONTAINER_INHERIT_ACE: u32 = 0x2;
pub const INHERIT_ONLY_ACE: u32 = 0x8;
pub const DIRECTORY_QUERY: u32 = 0x1;
pub const DIRECTORY_TRAVERSE: u32 = 0x2;
pub const DIRECTORY_CREATE_OBJECT: u32 = 0x4;
pub const DIRECTORY_CREATE_SUBDIRECTORY: u32 = 0x8;
pub const SYMBOLIC_LINK_ALL_ACCESS: u32 = 0x000F_0001;

#[link(name = "bcrypt", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
}
