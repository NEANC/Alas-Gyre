use gyre::{Action, Instance, Snapshot, Status, Transport};
use std::collections::HashSet;

pub struct Panel {
    pub instances: Vec<Instance>,
    pub transport: Transport,
    pub error: Option<String>,
    pub pending: HashSet<String>,
    pub read_only: bool,
}

impl Default for Panel {
    /// 等待网关的第一份快照。
    fn default() -> Self {
        Self {
            instances: Vec::new(),
            transport: Transport::Offline,
            error: None,
            pending: HashSet::new(),
            read_only: false,
        }
    }
}

impl Panel {
    /// 离线时只保留实例名称，恢复连接后整体替换。
    pub fn receive(&mut self, transport: Transport, snapshot: Snapshot) {
        self.read_only = snapshot.read_only;
        self.error = snapshot.error;
        if self.error.is_some() || transport == Transport::Offline {
            self.transport = Transport::Offline;
            for item in &mut self.instances {
                item.status = Status::Unknown;
                item.task = None;
            }
        } else {
            self.transport = transport;
            self.instances = snapshot.instances;
        }
    }

    /// 计算当前配置可执行的主操作。
    pub fn action(&self, name: &str) -> Option<Action> {
        if self.read_only || self.transport == Transport::Offline || self.pending.contains(name) {
            return None;
        }
        match self.instances.iter().find(|item| item.name == name)?.status {
            Status::Running => Some(Action::Stop),
            Status::Idle | Status::Error => Some(Action::Start),
            Status::Updating | Status::Unknown => None,
        }
    }

    /// 在派发时再次检查连接和状态，避免处理旧按钮消息。
    pub fn begin(&mut self, name: &str, action: Action) -> bool {
        self.action(name)
            .is_some_and(|allowed| action == allowed || action == Action::Restart)
            && self.pending.insert(name.to_owned())
    }

    /// 解除操作锁，并在下次推送前显示网关返回的状态。
    pub fn finish(&mut self, name: &str, result: Option<Instance>) {
        self.pending.remove(name);
        if self.transport != Transport::Offline
            && let Some(instance) = result
            && let Some(item) = self.instances.iter_mut().find(|item| item.name == name)
        {
            *item = instance;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只读快照照常显示任务，但主操作和右键重启均不可用。
    #[test]
    fn read_only_blocks_controls() {
        let mut panel = Panel::default();
        let mut data = snapshot(Status::Running);
        data.read_only = true;
        panel.receive(Transport::WebSocket, data);
        assert_eq!(panel.instances[0].status, Status::Running);
        assert_eq!(panel.action("daily"), None);
        assert!(!panel.begin("daily", Action::Restart));
        panel.receive(Transport::Http, snapshot(Status::Idle));
        assert_eq!(panel.action("daily"), Some(Action::Start));
    }

    /// 离线快照保留最后的列表，但禁止发出旧指令。
    #[test]
    fn offline_retains_rows_and_disables_commands() {
        let mut panel = Panel::default();
        panel.receive(Transport::Http, snapshot(Status::Running));
        panel.instances[0].task = Some("Daily".into());
        assert_eq!(panel.action("daily"), Some(Action::Stop));
        panel.receive(
            Transport::Offline,
            Snapshot {
                instances: vec![],
                error: Some("offline".into()),
                read_only: false,
            },
        );
        assert_eq!(panel.instances.len(), 1);
        assert_eq!(panel.instances[0].status, Status::Unknown);
        assert!(panel.instances[0].task.is_none());
        assert_eq!(panel.action("daily"), None);
        assert!(!panel.begin("daily", Action::Restart));
    }

    /// 原生连接丢失时，迟到的操作结果不能让离线实例看起来仍在运行。
    #[test]
    fn late_reply_does_not_restore_offline_state() {
        let mut panel = Panel::default();
        panel.receive(Transport::WebSocket, snapshot(Status::Idle));
        assert!(panel.begin("daily", Action::Start));
        panel.receive(
            Transport::WebSocket,
            Snapshot {
                error: Some("上游离线".into()),
                ..Default::default()
            },
        );
        panel.finish("daily", snapshot(Status::Running).instances.pop());
        assert_eq!(panel.instances[0].status, Status::Unknown);
        assert_eq!(panel.action("daily"), None);
        panel.receive(Transport::Http, snapshot(Status::Running));
        assert_eq!(panel.action("daily"), Some(Action::Stop));
    }

    /// 同一配置只允许一个未完成操作，推送刷新不能解除锁定。
    #[test]
    fn repeated_clicks_do_not_resubmit() {
        let mut panel = Panel::default();
        panel.receive(Transport::WebSocket, snapshot(Status::Idle));
        assert!(panel.begin("daily", Action::Start));
        panel.receive(Transport::WebSocket, snapshot(Status::Running));
        assert!(!panel.begin("daily", Action::Start));
        assert!(!panel.begin("daily", Action::Stop));
        panel.finish("daily", None);
        assert!(panel.begin("daily", Action::Stop));
    }

    /// 状态变化后丢弃过期按钮消息，并禁用未知和更新中状态。
    #[test]
    fn stale_and_unsafe_commands_are_rejected() {
        let mut panel = Panel::default();
        panel.receive(Transport::Http, snapshot(Status::Running));
        assert!(!panel.begin("daily", Action::Start));
        for status in [Status::Unknown, Status::Updating] {
            panel.receive(Transport::Http, snapshot(status));
            assert_eq!(panel.action("daily"), None);
            assert!(!panel.begin("daily", Action::Restart));
        }
    }

    /// 创建仅含一个配置的推送。
    fn snapshot(status: Status) -> Snapshot {
        Snapshot {
            instances: vec![Instance {
                name: "daily".into(),
                status,
                task: None,
            }],
            error: None,
            read_only: false,
        }
    }
}
