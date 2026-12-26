//! File discovery for SSH dialogues on the bounded file worker.
use super::{JoinHandle, PathBuf, Pool, config, file_work, io, key_picker};
use tokio::runtime::Runtime;

impl Pool {
    pub(crate) fn duplicate_ssh_host(&mut self, alias: String, allow_group_writable_config: bool) {
        let runtime = self.runtime.as_ref().expect("live runtime");
        stop_file_task(&mut self.ssh_duplicate);
        self.ssh_duplicate = Some(runtime.spawn(file_work(move || {
            config::Config::local(&key_picker::home()?, allow_group_writable_config)?
                .duplicate(&alias)
        })));
    }

    pub(crate) fn ssh_duplicate(&mut self) -> Option<io::Result<config::Draft>> {
        take_ready(
            &mut self.ssh_duplicate,
            self.runtime.as_ref().expect("live runtime"),
        )
    }

    pub(crate) fn scan_ssh_hosts(&mut self, allow_group_writable_config: bool) {
        let runtime = self.runtime.as_ref().expect("live runtime");
        stop_file_task(&mut self.ssh_hosts);
        self.ssh_hosts = Some(runtime.spawn(file_work(move || {
            config::Config::local(&key_picker::home()?, allow_group_writable_config)?.aliases()
        })));
    }

    pub(crate) fn ssh_hosts(&mut self) -> Option<io::Result<config::HostDiscovery>> {
        take_ready(
            &mut self.ssh_hosts,
            self.runtime.as_ref().expect("live runtime"),
        )
    }

    pub(crate) fn scan_ssh_keys(&mut self) {
        stop_file_task(&mut self.ssh_keys);
        self.ssh_keys = Some(
            self.runtime
                .as_ref()
                .expect("live runtime")
                .spawn(file_work(|| {
                    key_picker::scan(&key_picker::home()?.join(".ssh"))
                })),
        );
    }

    pub(crate) fn ssh_keys(&mut self) -> Option<io::Result<Vec<PathBuf>>> {
        take_ready(
            &mut self.ssh_keys,
            self.runtime.as_ref().expect("live runtime"),
        )
    }

    pub(crate) fn cancel_ssh_scans(&mut self) {
        stop_file_task(&mut self.ssh_duplicate);
        stop_file_task(&mut self.ssh_hosts);
        stop_file_task(&mut self.ssh_keys);
    }
}

fn stop_file_task<T>(slot: &mut Option<JoinHandle<io::Result<T>>>) {
    if let Some(task) = slot.take() {
        task.abort();
    }
}

fn take_ready<T>(
    slot: &mut Option<JoinHandle<io::Result<T>>>,
    runtime: &Runtime,
) -> Option<io::Result<T>> {
    if !slot.as_ref()?.is_finished() {
        return None;
    }
    let task = slot.take().expect("finished SSH file task");
    Some(
        runtime
            .block_on(task)
            .map_err(io::Error::other)
            .and_then(|result| result),
    )
}
