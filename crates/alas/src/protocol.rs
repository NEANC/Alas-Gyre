use crate::Status;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub const ASIDE: &str = "#pywebio-scope-aside";
pub const HEADER: &str = "#pywebio-scope-header_status";
pub const SWITCH: &str = "#pywebio-scope-scheduler_btn";
pub const RUNNING: &str = "#pywebio-scope-running_tasks";

// 只反序列化协议字段，跳过日志脚本中的 args.text 和其他未使用的参数。
#[derive(Deserialize)]
pub struct Frame {
    pub command: String,
    pub task_id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub spec: Widget,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Widget {
    #[serde(rename = "type", deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    pub scope: String,
    #[serde(deserialize_with = "nullable")]
    pub style: String,
    #[serde(deserialize_with = "nullable")]
    pub callback_id: String,
    #[serde(deserialize_with = "nullable")]
    pub code: String,
    pub eval: bool,
    #[serde(deserialize_with = "nullable")]
    pub args: Args,
    #[serde(deserialize_with = "nullable")]
    pub container: String,
    #[serde(deserialize_with = "nullable")]
    pub set_scope: String,
    #[serde(deserialize_with = "nullable")]
    content: String,
    #[serde(deserialize_with = "nullable")]
    buttons: Vec<Button>,
    #[serde(deserialize_with = "nullable")]
    contents: Vec<Option<Widget>>,
    data: Option<Contents>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Args {
    pub key: Value,
    pub value: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Contents {
    Widget { contents: Vec<Option<Widget>> },
    Other(serde::de::IgnoredAny),
}

/// 非必填字段的 JSON 空值等同于省略。
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
pub struct Button {
    #[serde(default, deserialize_with = "nullable")]
    pub label: String,
    #[serde(default, deserialize_with = "nullable")]
    pub color: String,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    disabled: bool,
}

impl Widget {
    /// 遍历自定义控件中同一作用域的子项。
    fn children(&self) -> impl Iterator<Item = &Widget> {
        let children = match &self.data {
            Some(Contents::Widget { contents }) => contents.as_slice(),
            _ => &[],
        };
        self.contents
            .iter()
            .chain(children)
            .flatten()
            .filter(|child| child.scope.is_empty() || child.scope == self.scope)
    }

    /// 调度开关只允许单个可用按钮。
    pub fn scheduler_button(&self) -> Option<(&Widget, &Button)> {
        if self.kind == "buttons"
            && !self.callback_id.is_empty()
            && let [button] = self.buttons.as_slice()
            && !button.disabled
            && button.value.as_u64() == Some(0)
        {
            return Some((self, button));
        }
        None
    }

    /// 侧栏按钮位于自定义控件的子项中。
    pub fn button(&self) -> Option<(&Widget, &Button)> {
        self.scheduler_button()
            .or_else(|| self.children().find_map(Self::button))
    }

    /// 识别 ALAS 状态图标的形状和颜色，忽略本地化的标签。
    pub fn header(&self) -> Option<Status> {
        if !self.content.is_empty() {
            let classes = self
                .content
                .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>'));
            let has = |class| classes.clone().any(|name| name == class);
            return Some(if has("text-warning") {
                Status::Error
            } else if has("spinner-grow") && has("text-success") {
                Status::Updating
            } else if has("spinner-border") && has("text-success") {
                Status::Running
            } else if has("spinner-border") && has("text-secondary") {
                Status::Idle
            } else {
                Status::Unknown
            });
        }
        self.children().find_map(Self::header)
    }

    /// 仅从实例侧栏读取有效的配置名称。
    pub fn instance(&self) -> Option<(&str, &str)> {
        let index = self.scope.strip_prefix("#pywebio-scope-alas-instance-")?;
        if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (widget, button) = self.button()?;
        let name = button.label.as_str();
        if button.color != "aside"
            || name.is_empty()
            || name.trim() != name
            || matches!(name, "." | "..")
            || name.ends_with(".json")
            || name.starts_with("template")
            || name.chars().count() > 120
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
        {
            return None;
        }
        Some((name, &widget.callback_id))
    }
}
