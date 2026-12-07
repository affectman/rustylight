//! The threads a frame passes through run above normal priority. They sleep in a socket or a
//! condition variable almost all the time; when a packet comes, a busy client (a browser, a
//! build, a second game) should not keep them waiting for a time slice, which shows as jitter
//! in the stream and as late input. Best effort: a system that refuses leaves the thread as it
//! was.

/// Raise the calling thread for the rest of its life. Returns whether the system agreed.
///
/// - Windows: `THREAD_PRIORITY_HIGHEST`.
/// - Apple: the user-interactive QoS class, which keeps the thread on performance cores and its
///   timers uncoalesced.
/// - Linux and Android: a 1 ns timer slack, and nice −10 where the user may set it (Android
///   lets apps raise their own threads, as `URGENT_DISPLAY` does).
pub fn raise_current_thread() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
        };
        // SAFETY: The pseudo handle of the calling thread and a documented priority.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) != 0 }
    }
    #[cfg(target_vendor = "apple")]
    {
        // SAFETY: Applies to the calling thread only; the class is a documented constant.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
                == 0
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: PR_SET_TIMERSLACK changes the calling thread's timer slack only.
        unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1 as libc::c_ulong, 0, 0, 0) };
        // The system call, not `libc::gettid`: the glibc of LG's webOS SDK predates the wrapper
        // (glibc 2.30) and the link fails.
        // SAFETY: SYS_gettid takes no arguments and names the calling thread.
        let thread = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        // SAFETY: `setpriority` with the calling thread's id applies to that thread alone.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, thread, -10) == 0 }
    }
    #[cfg(not(any(
        windows,
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android"
    )))]
    false
}

/// CPU time the calling thread has used so far (user and kernel), where the system tells.
pub(crate) fn thread_cpu_time() -> Option<std::time::Duration> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::Threading::{GetCurrentThread, GetThreadTimes},
        };
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: The pseudo handle of the calling thread and four writable FILETIMEs.
        if unsafe { GetThreadTimes(GetCurrentThread(), created, exited, kernel, user) } == 0 {
            return None;
        }
        let ticks = |time: &FILETIME| {
            (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
        };
        // FILETIME counts 100 ns.
        Some(std::time::Duration::from_nanos(
            (ticks(kernel) + ticks(user)).saturating_mul(100),
        ))
    }
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: A valid clock id and a writable timespec.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } != 0 {
            return None;
        }
        Some(std::time::Duration::new(
            u64::try_from(time.tv_sec).ok()?,
            u32::try_from(time.tv_nsec).ok()?,
        ))
    }
    #[cfg(not(any(
        windows,
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android"
    )))]
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thread_can_be_raised_and_keeps_working() {
        // Its own thread, so the raised priority ends with it. Linux may refuse the nice value
        // to an unprivileged user; the call must still return.
        let raised = std::thread::spawn(super::raise_current_thread)
            .join()
            .unwrap();
        #[cfg(any(windows, target_vendor = "apple"))]
        assert!(raised);
        #[cfg(not(any(windows, target_vendor = "apple")))]
        let _ = raised;
    }

    #[test]
    fn a_busy_thread_counts_its_cpu_time() {
        let before = super::thread_cpu_time().unwrap();
        let start = std::time::Instant::now();
        let mut spin = 0u64;
        while start.elapsed() < std::time::Duration::from_millis(60) {
            spin = std::hint::black_box(spin.wrapping_add(1));
        }
        let used = super::thread_cpu_time().unwrap() - before;
        // Windows counts in scheduler ticks of about 16 ms.
        assert!(used >= std::time::Duration::from_millis(15), "{used:?}");
    }
}
