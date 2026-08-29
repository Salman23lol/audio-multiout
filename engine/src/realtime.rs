//! Scheduling priority for the threads that actually move audio.
//!
//! Windows will not hand an ordinary process a reserved share of the CPU, but
//! it has a scheduler built for this problem: MMCSS. A thread registered under
//! the `Pro Audio` task is scheduled ahead of ordinary work, which is the
//! difference between audio that survives a busy machine and audio that
//! crackles whenever something else is compiling. Without it these callbacks
//! compete with every browser tab on equal terms, and a callback that arrives
//! late has already produced a gap by the time it runs.
//!
//! Registration has to happen *on* the thread doing the work, and cpal owns
//! the thread that runs a stream's callback — the thread that builds the
//! stream is not the one that serves it. So a callback registers itself the
//! first time it is called. Tagging the building thread would cost the same
//! and buy nothing.

/// Register the calling thread with MMCSS as a `Pro Audio` thread.
///
/// Cheap to call repeatedly, which is what lets an audio callback simply call
/// it every time rather than the caller having to arrange a one-shot: after
/// the first call this is a thread-local read.
///
/// Failure is deliberately silent. Every outcome is still audio playing; the
/// bad one is merely scheduled like anything else, and a machine with MMCSS
/// disabled is not a machine to interrupt with an error about it.
pub fn pro_audio() {
    imp::pro_audio();
}

/// Ask the scheduler to favour this process over ordinary background work.
///
/// The callbacks are covered by [`pro_audio`], but they are fed by threads
/// that are not audio threads themselves — the mixer, the room senders — and a
/// starved feeder empties a ring buffer just as effectively as a late
/// callback. Above-normal rather than high: this is a media app, not a driver,
/// and taking priority over the window manager would trade an audio glitch for
/// a stuttering desktop.
pub fn boost_process() {
    imp::boost_process();
}

#[cfg(windows)]
mod imp {
    use std::cell::Cell;

    use windows::core::w;
    use windows::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, AvSetMmThreadCharacteristicsW, GetCurrentProcess,
        SetPriorityClass,
    };

    thread_local! {
        /// Whether this thread has already asked. The audio callback runs
        /// hundreds of times a second and must not make a system call each
        /// time just to be told it is already registered.
        static JOINED: Cell<bool> = const { Cell::new(false) };
    }

    pub fn pro_audio() {
        if JOINED.with(|j| j.replace(true)) {
            return;
        }
        let mut index = 0u32;
        // The returned handle is deliberately dropped rather than kept to
        // revert with later. Registration is undone when the thread exits,
        // which for these threads is when the stream is torn down — exactly
        // when we would have reverted it anyway.
        unsafe {
            let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index);
        }
    }

    pub fn boost_process() {
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn pro_audio() {}
    pub fn boost_process() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joining_pro_audio_twice_on_one_thread_is_harmless() {
        // The callback calls this on every block, so the second call and the
        // thousandth have to be as safe as the first.
        pro_audio();
        pro_audio();
        pro_audio();
    }

    #[test]
    fn every_thread_can_join_on_its_own_behalf() {
        // Registration is per thread, so one thread joining must not leave
        // another believing it already has.
        let other = std::thread::spawn(|| {
            pro_audio();
            pro_audio();
        });
        pro_audio();
        other.join().expect("the second thread should not panic");
    }

    #[test]
    fn boosting_the_process_is_safe_to_repeat() {
        boost_process();
        boost_process();
    }
}
