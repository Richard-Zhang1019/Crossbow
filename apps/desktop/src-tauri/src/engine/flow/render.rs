// 配置渲染与覆写错误回写（拆分自 engine/flow.rs）。
use crate::*;

/// 渲染一份存储内容；覆写错误记在这份内容上，供 UI 展示。
pub(super) fn render_schema(
    schema: &mut crossbow_core::StoreSchema,
    use_overrides: bool,
) -> Result<crossbow_core::Rendered, String> {
    match crossbow_core::render_config_with(schema, use_overrides) {
        Ok(r) => {
            platform::validate_config(schema.engine.engine, &r.config)?;
            // 不在这里落盘。配置事务确认之前，存储里只能有已提交的状态；
            // 渲染出来的覆写错误留在内存里，随下一次成功的保存写盘。
            schema.clear_override_errors();
            Ok(r)
        }
        Err(crossbow_core::RenderError::OverrideFailed { id, detail, .. }) => {
            schema.set_override_error(&id, Some(detail.clone()));
            Err(trf!("覆写执行失败：{detail}", "Override failed: {detail}"))
        }
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverrideRenderStamp {
    id: String,
    kind: crossbow_core::OverrideKind,
    enabled: bool,
    content: String,
    last_error: Option<String>,
}

impl OverrideRenderStamp {
    pub(super) fn capture(over: &crossbow_core::OverrideDef) -> Self {
        Self {
            id: over.id.clone(),
            kind: over.kind,
            enabled: over.enabled,
            content: over.content.clone(),
            last_error: over.last_error.clone(),
        }
    }

    fn matches_unchanged(&self, current: &crossbow_core::OverrideDef) -> bool {
        current.kind == self.kind
            && current.enabled == self.enabled
            && current.content == self.content
            && current.last_error == self.last_error
    }
}

pub(super) fn apply_render_override_errors(
    data: &mut crossbow_core::StoreSchema,
    active_profile: &Option<String>,
    before: &[OverrideRenderStamp],
    after: &crossbow_core::StoreSchema,
) {
    if data.active_profile != *active_profile {
        return;
    }
    for stamp in before {
        let Some(rendered_over) = after.overrides.iter().find(|over| over.id == stamp.id) else {
            continue;
        };
        if rendered_over.last_error == stamp.last_error {
            continue;
        }
        // 渲染期间该 override 的内容/开关/类型/错误状态若被并发修改，保留新状态，不覆盖。
        let unchanged = data
            .overrides
            .iter()
            .find(|over| over.id == stamp.id)
            .is_some_and(|over| stamp.matches_unchanged(over));
        if unchanged {
            data.set_override_error(&stamp.id, rendered_over.last_error.clone());
        }
    }
}

/// 渲染已提交的当前配置（记录覆写错误到 store，供 UI 展示）。
///
/// 渲染可能执行外部覆写脚本，耗时不可控；锁内只克隆配置，渲染在锁外进行。
/// 完成后只按 override id 回写本次渲染真正改变的 last_error，期间并发写入
/// store 的其他修改（包括别的 override 错误）或新修改过的覆写脚本不会被旧报错覆盖。
pub(crate) fn render_current(
    state: &AppState,
    use_overrides: bool,
) -> Result<crossbow_core::Rendered, String> {
    let mut snapshot = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().clone()
    };
    let active_profile = snapshot.active_profile.clone();
    let before: Vec<OverrideRenderStamp> = snapshot
        .overrides
        .iter()
        .map(OverrideRenderStamp::capture)
        .collect();
    let rendered = render_schema(&mut snapshot, use_overrides);
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        apply_render_override_errors(store.data_mut(), &active_profile, &before, &snapshot);
    }
    rendered
}
