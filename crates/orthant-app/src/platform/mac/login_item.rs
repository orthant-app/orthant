//! Every ServiceManagement operation, including opening settings, runs on
//! one worker. Callers enqueue immediately and await the reply in GPUI.

use async_channel::Receiver;
use objc2::{class, msg_send, rc::autoreleasepool, runtime::AnyObject};
use orthant_core::login_item::{LoginItemStatus, mac_status_from_raw};
use std::{sync::mpsc, thread};

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

type Job = Box<dyn FnOnce() + Send>;

pub struct MacLoginItemWorker {
    jobs: mpsc::Sender<Job>,
}

// Settings will enqueue these operations. Startup only reads status.
const _: fn(&MacLoginItemWorker, bool) -> Receiver<LoginItemStatus> =
    MacLoginItemWorker::set_enabled;
const _: fn(&MacLoginItemWorker) -> Receiver<()> = MacLoginItemWorker::open_settings;

impl MacLoginItemWorker {
    pub fn new() -> Self {
        let (jobs, queue) = mpsc::channel::<Job>();
        // Drop closes the sender. The thread drains queued work and exits
        // without ever making the main thread wait for daemon IPC.
        thread::spawn(move || {
            for job in queue {
                autoreleasepool(|_| job());
            }
        });
        Self { jobs }
    }

    fn submit<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
        let (result, reply) = async_channel::bounded(1);
        // If the worker has exited, dropping the job closes the reply.
        let _ = self.jobs.send(Box::new(move || {
            let _ = result.try_send(job());
        }));
        reply
    }

    pub fn status(&self) -> Receiver<LoginItemStatus> {
        self.submit(read_status)
    }

    pub fn set_enabled(&self, enabled: bool) -> Receiver<LoginItemStatus> {
        self.submit(move || {
            // SAFETY: SMAppService's synchronous methods take an autoreleasing
            // NSError out-pointer. It remains valid inside the job's pool.
            unsafe {
                let service: *mut AnyObject = msg_send![class!(SMAppService), mainAppService];
                let mut error: *mut AnyObject = std::ptr::null_mut();
                let ok: bool = if enabled {
                    msg_send![service, registerAndReturnError: &mut error]
                } else {
                    msg_send![service, unregisterAndReturnError: &mut error]
                };
                if !ok {
                    let code: isize = if error.is_null() {
                        0
                    } else {
                        msg_send![error, code]
                    };
                    crate::log::line("login-item: change failed", &[("code", code.to_string())]);
                }
            }
            // Report what macOS actually allows, even after a refusal.
            read_status()
        })
    }

    pub fn open_settings(&self) -> Receiver<()> {
        self.submit(|| {
            // SAFETY: this class method takes no arguments and returns void.
            unsafe {
                let _: () = msg_send![class!(SMAppService), openSystemSettingsLoginItems];
            }
        })
    }
}

fn read_status() -> LoginItemStatus {
    // SAFETY: mainAppService returns SMAppService, whose status is NSInteger.
    unsafe {
        let service: *mut AnyObject = msg_send![class!(SMAppService), mainAppService];
        mac_status_from_raw(msg_send![service, status])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn read_only_status_waits_its_turn_on_the_worker() {
        let worker = MacLoginItemWorker::new();
        let (release, wait) = mpsc::channel();
        let first = worker.submit(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            thread::current().id()
        });
        let status = worker.status();
        assert!(matches!(
            status.try_recv(),
            Err(async_channel::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        assert_ne!(first.recv_blocking().unwrap(), thread::current().id());
        assert!(matches!(
            status.recv_blocking().unwrap(),
            LoginItemStatus::Disabled
                | LoginItemStatus::Enabled
                | LoginItemStatus::RequiresApproval
        ));
    }

    #[test]
    fn queued_work_runs_fifo_on_one_thread_and_drains_after_drop() {
        let worker = MacLoginItemWorker::new();
        let (events, results) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let start = events.clone();
        let first = worker.submit(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            start.send((1, thread::current().id())).unwrap();
        });
        let second = worker.submit(move || {
            events.send((2, thread::current().id())).unwrap();
        });
        drop(worker);
        release.send(()).unwrap();
        first.recv_blocking().unwrap();
        second.recv_blocking().unwrap();
        let thread = results.recv().unwrap();
        assert_eq!(thread.0, 1);
        assert_ne!(thread.1, thread::current().id());
        assert_eq!(results.recv().unwrap(), (2, thread.1));
    }
}
