//! `deskstream service`: shares a Windows computer from a system service, which also shows and controls
//! what Windows keeps from ordinary programs: the login and lock screens, questions about administrator
//! rights, and programs that run with them. It is a machine of its own, with its own key and browsers,
//! kept where only administrators can write.
//!
//! The service itself runs apart from every screen. It starts a worker, with its own rights, in the
//! session that the display shows, and a new one when another user's session is shown.

use crate::{config, driver, join, pair, pin, share};
use anyhow::{Context, Result, bail};
use std::{
    ffi::c_void,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed}},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW},
            *,
        },
        System::{
            JobObjects::*, LibraryLoader::*, Registry::*, RemoteDesktop::WTSGetActiveConsoleSessionId, Services::*, Threading::*,
        },
        UI::{
            Shell::FOLDERID_ProgramFiles,
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    },
    core::{BOOL, HSTRING, PCWSTR, PWSTR, s, w},
};

const NAME: PCWSTR = w!("Deskstream");

/// Program Files\Deskstream.
pub fn folder() -> Result<PathBuf> {
    Ok(driver::known(&FOLDERID_ProgramFiles)?.join("Deskstream"))
}

/// Key, PIN and browsers.
pub fn state() -> Result<PathBuf> {
    Ok(folder()?.join("service"))
}

pub fn elevated() -> bool {
    // SAFETY: this handle needs no closing.
    has_admin(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

fn has_admin(process: HANDLE) -> windows::core::Result<bool> {
    let mut token = HANDLE::default();
    let (mut e, mut n) = (TOKEN_ELEVATION::default(), 0);
    // SAFETY: the buffer has the size that is passed.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let r = GetTokenInformation(token, TokenElevation, Some((&raw mut e).cast()), size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        let _ = CloseHandle(token);
        r.map(|()| e.TokenIsElevated != 0)
    }
}

/// Whether the program in front has administrator rights and this one does not. Windows then drops
/// our input to it, and SendInput does not say so.
pub fn front_ignores_us() -> bool {
    if elevated() {
        return false;
    }
    // SAFETY: the handle is closed after its last use.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let r = has_admin(p);
        let _ = CloseHandle(p);
        r.unwrap_or(false)
    }
}

fn need_admin() -> Result<()> {
    if !elevated() {
        bail!("this needs an administrator. Right-click the Start button, choose \"Terminal (Admin)\", and run it there");
    }
    Ok(())
}

/// Makes the folder, for the system and administrators alone.
fn private(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the list belongs to the descriptor, which is freed after its last use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"), SDDL_REVISION_1, &mut sd, None)?;
        let (mut there, mut acl, mut default) = (BOOL(0), std::ptr::null_mut(), BOOL(0));
        let r = GetSecurityDescriptorDacl(sd, &mut there, &mut acl, &mut default).and_then(|()| {
            SetNamedSecurityInfoW(
                &HSTRING::from(dir),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
            .ok()
        });
        LocalFree(Some(HLOCAL(sd.0)));
        r.with_context(|| format!("cannot protect {}", dir.display()))
    }
}

// ---------------------------------------------------------------- on and off

/// Closed when dropped.
struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        // SAFETY: opened by us, and closed once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager() -> Result<Sc> {
    // SAFETY: a plain call.
    Ok(Sc(unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE) }.context("cannot reach the services of Windows")?))
}

/// The service, if it is installed.
fn find(m: &Sc) -> Result<Option<Sc>> {
    // SAFETY: `m` is open.
    match unsafe { OpenServiceW(m.0, NAME, SERVICE_ALL_ACCESS) } {
        Ok(s) => Ok(Some(Sc(s))),
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Opens it for what needs no administrator, if it is installed.
fn reach(rights: u32) -> windows::core::Result<Option<Sc>> {
    // SAFETY: plain calls. Both are closed once.
    unsafe {
        let m = Sc(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        match OpenServiceW(m.0, NAME, SERVICE_QUERY_STATUS | rights) {
            Ok(s) => Ok(Some(Sc(s))),
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Whether it runs, if it is installed. Anyone may ask this.
pub fn runs() -> Option<bool> {
    let s = reach(0).ok()??;
    let mut st = SERVICE_STATUS::default();
    // SAFETY: `s` is open.
    let r = unsafe { QueryServiceStatus(s.0, &mut st) };
    Some(r.is_ok() && st.dwCurrentState != SERVICE_STOPPED)
}

/// Why `permit` has not let us in.
fn denied(e: windows::core::Error) -> anyhow::Error {
    if e.code() != ERROR_ACCESS_DENIED.to_hresult() {
        return e.into();
    }
    anyhow::anyhow!("an older version set it up, so only an administrator can start and stop it. Run this once in a terminal opened with \"Run as administrator\": deskstream service on")
}

/// Lets it share again after `pause`. Leaves alone one that an administrator has turned off.
pub fn resume() -> Result<()> {
    if runs() != Some(false) {
        return Ok(());
    }
    let Some(s) = reach(SERVICE_START).map_err(denied)? else { return Ok(()) };
    // SAFETY: `s` is open.
    match unsafe { StartServiceW(s.0, None) } {
        Err(e) if [ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DISABLED].iter().any(|k| e.code() == k.to_hresult()) => Ok(()),
        r => Ok(r?),
    }
}

/// Ends it until `resume`, also after a restart of the computer. `false`: it did not run.
pub fn pause() -> Result<bool> {
    if runs() != Some(true) {
        return Ok(false);
    }
    let Some(s) = reach(SERVICE_STOP).map_err(denied)? else { return Ok(false) };
    stop(&s).map(|()| true)
}

/// Whether it starts with the computer.
fn at_boot(s: &Sc, on: bool) -> Result<()> {
    let start = if on { SERVICE_AUTO_START } else { SERVICE_DEMAND_START };
    let same = SERVICE_NO_CHANGE;
    // SAFETY: `s` is open, and everything else stays as it is.
    unsafe { ChangeServiceConfigW(s.0, ENUM_SERVICE_TYPE(same), start, SERVICE_ERROR(same), None, None, None, None, None, None, None) }
        .context("cannot change whether the service starts with the computer")
}

/// Lets whoever uses this computer start and stop the service, as they can with a copy of their own. No
/// more than that: who may change a service can have it run anything, with the rights of the system.
fn permit(s: &Sc) -> Result<()> {
    let list = w!("D:(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPWPLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)");
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `s` is open, and the descriptor is freed after its last use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(list, SDDL_REVISION_1, &mut sd, None)?;
        let r = SetServiceObjectSecurity(s.0, DACL_SECURITY_INFORMATION, sd);
        LocalFree(Some(HLOCAL(sd.0)));
        r.context("cannot decide who may start and stop the service")
    }
}

fn stop(s: &Sc) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(15);
    let mut st = SERVICE_STATUS::default();
    // SAFETY: `s` is open.
    unsafe {
        // Fails when it does not run, which is as good.
        let _ = ControlService(s.0, SERVICE_CONTROL_STOP, &mut st);
        loop {
            QueryServiceStatus(s.0, &mut st)?;
            if st.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            if Instant::now() > until {
                bail!("the service does not stop");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `run`: also starts it.
fn install(m: &Sc, exe: &Path, run: bool) -> Result<()> {
    let command = HSTRING::from(format!("\"{}\" service main", exe.display()));
    // SAFETY: every text and structure outlives its call.
    unsafe {
        let s = match find(m)? {
            Some(s) => s,
            None => Sc(CreateServiceW(
                m.0,
                NAME,
                w!("Deskstream"),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                &command,
                None,
                None,
                w!("Tcpip\0"),
                None,
                None,
            )?),
        };
        let mut again = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5000 }];
        let f = SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86400, cActions: 1, lpsaActions: again.as_mut_ptr(), ..Default::default() };
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_FAILURE_ACTIONS, Some((&raw const f).cast()))?;
        let mut text = HSTRING::from("Shares this computer's screen through Deskstream, including the login and lock screens.").to_vec();
        text.push(0);
        let d = SERVICE_DESCRIPTIONW { lpDescription: PWSTR(text.as_mut_ptr()) };
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, Some((&raw const d).cast()))?;
        permit(&s)?;
        if run {
            StartServiceW(s.0, None).context("the service does not start")?;
        }
        Ok(())
    }
}

/// Installs the driver if the config wants it, and otherwise removes it. Returns whether it is new.
fn devices(cfg: &config::Config, me: &Path, exe: &Path) -> Result<bool> {
    if !cfg.share.input_devices {
        return driver::remove().map(|()| false);
    }
    let (from, to) = (me.with_file_name(driver::DLL), exe.with_file_name(driver::DLL));
    if from != to {
        std::fs::copy(&from, &to).with_context(|| format!("cannot copy {}", from.display()))?;
    }
    driver::install(&to)
}

/// Has the service run this program, with this config, now if `run`. The inner result is that of the
/// driver, without which the service works.
fn renew(m: &Sc, cfg: &config::Config, run: bool) -> Result<Result<bool>> {
    if let Some(s) = find(m)? {
        stop(&s)?;
        if run {
            // Stopping it has changed that, and what follows may fail.
            at_boot(&s, true)?;
        }
    }
    let (me, exe) = (std::env::current_exe()?, folder()?.join("deskstream.exe"));
    if me != exe {
        // Its worker can take a moment to let go of the file.
        let until = Instant::now() + Duration::from_secs(5);
        while let Err(e) = std::fs::copy(&me, &exe) {
            if Instant::now() > until {
                return Err(e).with_context(|| format!("cannot write {}", exe.display()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let driver = devices(cfg, &me, &exe);
    cfg.servers().iter().for_each(config::Server::forget_state);
    install(m, &exe, run)?;
    Ok(driver)
}

pub async fn on(address: Option<&str>) -> Result<()> {
    need_admin()?;
    let dir = state()?;
    let path = dir.join("client.toml");
    if address.is_none() && !path.exists() {
        bail!("say on which server to share it: deskstream service on SERVER");
    }
    private(&dir)?;
    if pin::stored(&dir).is_none() {
        println!("Whoever opens this computer this way can do everything on it, so it needs a PIN of its own.");
        pin::set(&dir, &pin::prompt("New PIN, at least 6 characters")?)?;
    }
    let joined = match address {
        Some(a) => Some(join::enter(&path, a, join::name_with("-service"), &mut join::ask_in_terminal).await?),
        None => None,
    };

    let cfg = config::load(&path)?;
    match renew(&manager()?, &cfg, true)? {
        Ok(true) => println!("Installed a driver, so that games hear the mouse and keyboard of viewers. To do without it: deskstream service games off\n"),
        Ok(false) => {}
        Err(e) if cfg.share.input_devices => println!("Some games will not hear the mouse and keyboard of viewers, as the driver for that cannot be installed: {e:#}\n"),
        Err(e) => println!("The driver for games is still there, as it cannot be removed: {e:#}\n"),
    }
    if !join::came_online(&cfg).await {
        bail!("the service did not come online. To see why, open {}", dir.join("log.txt").display());
    }
    println!("This computer is shared by a service, with its login and lock screens and questions about administrator rights.\n");
    join::tell(&cfg, joined, "service")?;
    println!("After an update of deskstream, run this again: deskstream service on");
    Ok(())
}

/// Whether games hear the mouse and keyboard of those who open the service.
pub fn games(on: bool) -> Result<()> {
    need_admin()?;
    let path = state()?.join("client.toml");
    let m = manager()?;
    if find(&m)?.is_none() {
        bail!("there is no service yet; to change that: deskstream service on SERVER");
    }
    if on && !config::load(&path)?.share.allow_input {
        bail!("whoever opens the service may only watch; to change that, write allow_input = true under [share] in {}", path.display());
    }
    let save = |on: bool| config::save_share(&path, &[("input_devices", on.to_string())]);
    // One that somebody has stopped must not share again because of this.
    let ran = runs() == Some(true);
    save(on)?;
    println!("One moment. Whoever is watching through the service is cut off until this is done.\n");
    let what = if on { "the driver cannot be installed" } else { "the driver cannot be removed" };
    let r = config::load(&path).and_then(|cfg| renew(&m, &cfg, ran)).and_then(|driver| driver.context(what));
    if on && r.is_err() {
        // Or it would be tried again with every update.
        save(false)?;
    }
    r?;
    if on {
        println!("Games now hear the mouse and keyboard of those who open the service. Online games may refuse that, or ban you for it.\n\nTo turn it off: deskstream service games off");
    } else {
        println!("The driver is gone. Games that ignore viewers do so again.");
    }
    Ok(())
}

/// The driver without the service.
pub fn driver(on: bool) -> Result<()> {
    need_admin()?;
    private(&state()?)?;
    if on { driver::install(&std::env::current_exe()?.with_file_name(driver::DLL)).map(drop) } else { driver::remove() }
}

pub fn pair() -> Result<()> {
    need_admin()?;
    let path = state()?.join("client.toml");
    if !path.exists() {
        bail!("there is no service yet; to change that: deskstream service on SERVER");
    }
    let cfg = config::load(&path)?;
    pair::run(&cfg, cfg.servers(), false)
}

pub fn off() -> Result<()> {
    need_admin()?;
    let m = manager()?;
    let Some(s) = find(&m)? else {
        println!("There is no service.");
        return Ok(());
    };
    stop(&s)?;
    // SAFETY: `s` is open.
    unsafe { DeleteService(s.0)? };
    driver::remove().context("the service is gone, but not its driver")?;
    println!("Stopped. Its key, PIN and browsers stay in {}.", state()?.display());
    Ok(())
}

// ---------------------------------------------------------------- the service

/// Set when Windows wants the service to end.
static STOP: AtomicIsize = AtomicIsize::new(0);
/// Whether somebody stopped it, and not Windows, which is shutting down.
static BY_HAND: AtomicBool = AtomicBool::new(false);
static FAILED: Mutex<Option<anyhow::Error>> = Mutex::new(None);

/// Run by Windows.
pub fn main() -> Result<()> {
    let mut name = HSTRING::from("Deskstream").to_vec();
    name.push(0);
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(begin) }, SERVICE_TABLE_ENTRYW::default()];
    // SAFETY: the table ends with an empty entry and lives until the service has ended.
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.context("this is run by Windows; to turn it on: deskstream service on")?;
    FAILED.lock().unwrap().take().map_or(Ok(()), Err)
}

extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    if matches!(code, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        BY_HAND.fetch_or(code == SERVICE_CONTROL_STOP, Relaxed);
        // SAFETY: the event stays open as long as the service runs.
        let _ = unsafe { SetEvent(HANDLE(STOP.load(Relaxed) as *mut c_void)) };
    }
    NO_ERROR.0
}

extern "system" fn begin(_: u32, _: *mut PWSTR) {
    // SAFETY: called once, by Windows, on a thread for the service.
    unsafe {
        let Ok(stop) = CreateEventW(None, true, false, None) else { return };
        STOP.store(stop.0 as isize, Relaxed);
        let Ok(h) = RegisterServiceCtrlHandlerExW(NAME, Some(control), None) else { return };
        let tell = |state, code| {
            let _ = SetServiceStatus(h, &SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: state,
                dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
                dwWin32ExitCode: code,
                ..Default::default()
            });
        };
        tell(SERVICE_RUNNING, 0);
        // Whoever starts and stops it may not change this themselves, see `permit`.
        let boot = |on| {
            let r = manager().and_then(|m| find(&m)).and_then(|s| s.map_or(Ok(()), |s| at_boot(&s, on)));
            if let Err(e) = r {
                note(&format!("{e:#}"));
            }
        };
        boot(true);
        let r = serve(stop);
        if r.is_ok() && BY_HAND.load(Relaxed) {
            boot(false);
        }
        let code = if r.is_ok() { 0 } else { ERROR_SERVICE_SPECIFIC_ERROR.0 };
        *FAILED.lock().unwrap() = r.err();
        tell(SERVICE_STOPPED, code);
    }
}

struct Worker {
    process: HANDLE,
    session: u32,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // SAFETY: the handle is ours, and closed once.
        unsafe {
            let _ = TerminateProcess(self.process, 0);
            WaitForSingleObject(self.process, 5000);
            let _ = CloseHandle(self.process);
        }
    }
}

unsafe fn serve(stop: HANDLE) -> Result<()> {
    unsafe {
        // Workers end with the service, however it ends.
        let job = CreateJobObjectW(None, None)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
        // Handed to the worker, as a name could be taken by others first.
        let inherit = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, bInheritHandle: true.into(), ..Default::default() };
        let keys = CreateEventW(Some(&inherit), false, false, None)?;

        let mut worker: Option<Worker> = None;
        let mut next = Instant::now();
        loop {
            // No session has the display for a moment, whenever that changes.
            let session = WTSGetActiveConsoleSessionId();
            if worker.as_ref().is_some_and(|w| w.session != session) {
                worker = None;
                next = Instant::now();
            }
            if worker.is_none() && session != u32::MAX && Instant::now() >= next {
                next = Instant::now() + Duration::from_secs(5);
                match spawn(session, job, keys) {
                    Ok(w) => worker = Some(w),
                    Err(e) => note(&format!("cannot start in session {session}: {e:#}")),
                }
            }
            let mut all = vec![stop, keys];
            all.extend(worker.as_ref().map(|w| w.process));
            match WaitForMultipleObjects(&all, false, 500) {
                WAIT_OBJECT_0 => return Ok(()),
                n if n.0 == WAIT_OBJECT_0.0 + 1 => {
                    if let Err(e) = ctrl_alt_del() {
                        note(&format!("Ctrl+Alt+Del: {e:#}"));
                    }
                }
                n if n.0 == WAIT_OBJECT_0.0 + 2 => worker = None,
                WAIT_FAILED => return Err(windows::core::Error::from_thread().into()),
                _ => {}
            }
        }
    }
}

fn log() -> Result<std::fs::File> {
    let path = state()?.join("log.txt");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&path);
    }
    // Appends, whoever else writes to it.
    Ok(std::fs::OpenOptions::new().create(true).append(true).share_mode(3).open(path)?)
}

fn note(text: &str) {
    use std::io::Write;
    if let Ok(mut f) = log() {
        let _ = writeln!(f, "service: {text}");
    }
}

/// Starts this program in a session, with the rights of the service.
unsafe fn spawn(session: u32, job: HANDLE, keys: HANDLE) -> Result<Worker> {
    unsafe {
        let mut mine = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut mine)?;
        let mut token = HANDLE::default();
        let r = DuplicateTokenEx(mine, TOKEN_ALL_ACCESS, None, SecurityImpersonation, TokenPrimary, &mut token);
        let _ = CloseHandle(mine);
        r?;
        let done = (|| {
            SetTokenInformation(token, TokenSessionId, (&raw const session).cast(), size_of::<u32>() as u32)?;
            let log = log()?;
            let out = HANDLE(log.as_raw_handle());
            SetHandleInformation(out, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
            let exe = std::env::current_exe()?;
            let mut line = HSTRING::from(format!("\"{}\" service work {}", exe.display(), keys.0 as usize)).to_vec();
            line.push(0);
            let mut desktop = HSTRING::from("winsta0\\default").to_vec();
            desktop.push(0);
            let start = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                dwFlags: STARTF_USESTDHANDLES,
                hStdOutput: out,
                hStdError: out,
                ..Default::default()
            };
            let mut p = PROCESS_INFORMATION::default();
            CreateProcessAsUserW(
                Some(token),
                &HSTRING::from(exe.as_path()),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                None,
                None,
                &start,
                &mut p,
            )?;
            let w = Worker { process: p.hProcess, session };
            // Before it can start anything.
            let r = AssignProcessToJobObject(job, p.hProcess);
            ResumeThread(p.hThread);
            let _ = CloseHandle(p.hThread);
            r?;
            Ok(w)
        })();
        let _ = CloseHandle(token);
        done
    }
}

/// Only the service may press these keys, and only while a policy allows it. So it does, for a moment.
unsafe fn ctrl_alt_del() -> Result<()> {
    const KEY: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
    const VALUE: PCWSTR = w!("SoftwareSASGeneration");
    unsafe {
        let lib = LoadLibraryExW(w!("sas.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).context("this Windows has no sas.dll")?;
        let f = GetProcAddress(lib, s!("SendSAS")).context("sas.dll has no SendSAS")?;
        let send: extern "system" fn(BOOL) = std::mem::transmute(f);
        let (mut old, mut n) = (0u32, 4u32);
        let had = RegGetValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, RRF_RT_REG_DWORD, None, Some((&raw mut old).cast()), Some(&mut n)).is_ok();
        // Bit 0 stands for services.
        let set = |v: u32| RegSetKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE, REG_DWORD.0, Some((&raw const v).cast()), 4).ok();
        if !had || old & 1 == 0 {
            set(old | 1)?;
        }
        send(false.into());
        if !had {
            RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, KEY, VALUE).ok()?;
        } else if old & 1 == 0 {
            set(old)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the worker

/// The event that makes the service press Ctrl+Alt+Del. 0 in every other process.
static KEYS: AtomicIsize = AtomicIsize::new(0);

/// Whether this process can have Ctrl+Alt+Del pressed.
pub fn has_keys() -> bool {
    KEYS.load(Relaxed) != 0
}

pub fn press_keys() {
    if has_keys() {
        // SAFETY: the handle came from the service and stays open.
        let _ = unsafe { SetEvent(HANDLE(KEYS.load(Relaxed) as *mut c_void)) };
    }
}

pub async fn work(keys: &str) -> Result<()> {
    let mut cfg = config::load(&state()?.join("client.toml"))?;
    if pin::stored(&cfg.dir).is_none() {
        bail!("no PIN is set for the service; run: deskstream service on");
    }
    KEYS.store(keys.parse()?, Relaxed);
    // They would be read and written with the rights of the system, not of whoever is logged in.
    cfg.share.files = false;
    share::run(cfg).await
}
