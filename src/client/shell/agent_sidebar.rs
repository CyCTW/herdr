use std::collections::HashMap;

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Widget},
};

use super::*;

pub(super) struct AgentRow {
    pub(super) pane_id: String,
    pub(super) workspace_id: String,
    pub(super) workspace_label: String,
    pub(super) status: crate::api::schema::AgentStatus,
    pub(super) focused: bool,
    pub(super) pinned: bool,
    pub(super) rows: Vec<Vec<crate::ui::ResolvedToken>>,
}

/// When this client saw an agent enter its current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentStatusAge {
    pub(crate) status: crate::api::schema::AgentStatus,
    pub(crate) since: std::time::Instant,
    /// False when the agent already held the state at this client's first look at
    /// its machine, so the state really began earlier.
    pub(crate) exact: bool,
}

/// Whether the agent panel times this state. Idle and unknown agents are not waiting
/// on anything, so their age is noise.
pub(super) fn state_age_shown(status: crate::api::schema::AgentStatus) -> bool {
    use crate::api::schema::AgentStatus;
    matches!(
        status,
        AgentStatus::Blocked | AgentStatus::Working | AgentStatus::Done
    )
}

/// Time in state as the sidebar shows it: "<1m", "4m", "1h05m", "2d3h", with a
/// trailing "+" when the state began before this client first looked.
pub(super) fn format_state_age(
    age: &AgentStatusAge,
    status: crate::api::schema::AgentStatus,
    now: std::time::Instant,
) -> Option<String> {
    if age.status != status || !state_age_shown(status) {
        return None;
    }
    let minutes = now.saturating_duration_since(age.since).as_secs() / 60;
    if minutes == 0 {
        return age.exact.then(|| "<1m".to_owned());
    }
    let text = if minutes < 60 {
        format!("{minutes}m")
    } else if minutes < 24 * 60 {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{}d{}h", minutes / (24 * 60), minutes % (24 * 60) / 60)
    };
    Some(if age.exact { text } else { format!("{text}+") })
}

/// A pane whose agent the person pinned to the top of the agent panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentPin {
    pub(crate) endpoint_id: ClientEndpointId,
    pub(crate) pane_id: String,
}

/// How the agent panel orders agents: the sort mode, with pinned panes first.
#[derive(Clone, Copy)]
pub(super) struct AgentOrder<'a> {
    pub(super) sort: crate::config::AgentPanelSortConfig,
    pub(super) pins: &'a [AgentPin],
}

impl AgentOrder<'_> {
    /// Place among pinned panes, in pin order; unpinned panes sort after all of them.
    pub(super) fn pin_rank(&self, endpoint_id: &ClientEndpointId, pane_id: &str) -> usize {
        self.pins
            .iter()
            .position(|pin| &pin.endpoint_id == endpoint_id && pin.pane_id == pane_id)
            .unwrap_or(usize::MAX)
    }
}

impl ClientShellConfig {
    pub(super) fn agent_order(&self) -> AgentOrder<'_> {
        AgentOrder {
            sort: self.agent_panel_sort,
            pins: &self.pinned_agents,
        }
    }

    pub(super) fn agent_pinned(&self, endpoint_id: &ClientEndpointId, pane_id: &str) -> bool {
        self.pinned_agents
            .iter()
            .any(|pin| &pin.endpoint_id == endpoint_id && pin.pane_id == pane_id)
    }

    /// Pin a pane's agent to the top, or unpin it. Returns whether it is now pinned.
    pub(super) fn toggle_agent_pin(
        &mut self,
        endpoint_id: &ClientEndpointId,
        pane_id: &str,
    ) -> bool {
        let before = self.pinned_agents.len();
        self.pinned_agents
            .retain(|pin| !(&pin.endpoint_id == endpoint_id && pin.pane_id == pane_id));
        if self.pinned_agents.len() != before {
            return false;
        }
        self.pinned_agents.push(AgentPin {
            endpoint_id: endpoint_id.clone(),
            pane_id: pane_id.to_owned(),
        });
        true
    }

    /// Fold or unfold an agent group. Returns whether it is now folded.
    pub(super) fn toggle_agent_group_fold(&mut self, key: &str) -> bool {
        if self.folded_agent_groups.remove(key) {
            return false;
        }
        self.folded_agent_groups.insert(key.to_owned());
        true
    }
}

/// Status section of the priority-sorted agent list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AgentSection {
    NeedsYou,
    Done,
    Working,
    Idle,
}

impl AgentSection {
    pub(super) fn of(status: crate::api::schema::AgentStatus) -> Self {
        use crate::api::schema::AgentStatus;
        match status {
            AgentStatus::Blocked => Self::NeedsYou,
            AgentStatus::Done => Self::Done,
            AgentStatus::Working => Self::Working,
            AgentStatus::Idle | AgentStatus::Unknown => Self::Idle,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::Done => "done",
            Self::Working => "working",
            Self::Idle => "idle",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs-you",
            Self::Done => "done",
            Self::Working => "working",
            Self::Idle => "idle",
        }
    }

    fn status(self) -> crate::api::schema::AgentStatus {
        use crate::api::schema::AgentStatus;
        match self {
            Self::NeedsYou => AgentStatus::Blocked,
            Self::Done => AgentStatus::Done,
            Self::Working => AgentStatus::Working,
            Self::Idle => AgentStatus::Idle,
        }
    }
}

/// A headed group of the expanded agent list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AgentGroup {
    Pinned,
    Status(AgentSection),
    Workspace {
        endpoint_key: String,
        workspace_id: String,
        label: String,
    },
}

impl AgentGroup {
    /// The group a row falls in: pinned rows first, then by status or by workspace.
    pub(super) fn of(
        sort: crate::config::AgentPanelSortConfig,
        pinned: bool,
        status: crate::api::schema::AgentStatus,
        endpoint_id: &ClientEndpointId,
        workspace_id: &str,
        label: impl FnOnce() -> String,
    ) -> Self {
        if pinned {
            return Self::Pinned;
        }
        match sort {
            crate::config::AgentPanelSortConfig::Priority => Self::Status(AgentSection::of(status)),
            crate::config::AgentPanelSortConfig::Spaces => Self::Workspace {
                endpoint_key: endpoint_id.storage_key(),
                workspace_id: workspace_id.to_owned(),
                label: label(),
            },
        }
    }

    /// Stable identity saved in client preferences while the group is folded.
    pub(super) fn fold_key(&self) -> String {
        match self {
            Self::Pinned => "pinned".to_owned(),
            Self::Status(section) => format!("status:{}", section.key()),
            Self::Workspace {
                endpoint_key,
                workspace_id,
                ..
            } => format!("workspace:{endpoint_key}/{workspace_id}"),
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Pinned => "pinned",
            Self::Status(section) => section.label(),
            Self::Workspace { label, .. } => label,
        }
    }
}

/// One entry of the expanded agent list: a group heading or an agent row.
pub(super) enum AgentListItem<'a, T> {
    Heading {
        group: AgentGroup,
        count: usize,
        urgent: crate::api::schema::AgentStatus,
        folded: bool,
    },
    Agent(&'a T),
}

impl<T> AgentListItem<'_, T> {
    pub(super) fn lines(&self, agent_lines: impl Fn(&T) -> usize) -> usize {
        match self {
            Self::Heading { .. } => 1,
            Self::Agent(row) => agent_lines(row),
        }
    }
}

/// The expanded agent list as drawn, and where each source row landed in it.
pub(super) struct AgentList<'a, T> {
    pub(super) items: Vec<AgentListItem<'a, T>>,
    /// For each row, the item that shows it: its own row, or its folded group's heading.
    pub(super) row_items: Vec<usize>,
}

/// Whether the expanded agent list shows group headings.
///
/// Custom agent views own their order and stay flat. A body too short for a heading
/// and the tallest agent row keeps the plain list, so a heading never pushes its
/// agents out of view.
pub(super) fn agent_groups_shown<T>(
    agent_view_label: Option<&str>,
    rows: &[T],
    row_lines: impl Fn(&T) -> usize,
    body_height: u16,
) -> bool {
    agent_view_label.is_none()
        && rows.iter().map(row_lines).max().unwrap_or(0).max(1) < usize::from(body_height)
}

/// Height of the scrollable agent list below the panel header.
pub(super) fn agent_body_height(area: Rect) -> u16 {
    area.height.saturating_sub(3)
}

/// Head each run of rows that share a group, leaving out the rows of folded groups.
pub(super) fn agent_list<'a, T>(
    rows: &'a [T],
    grouped: bool,
    folded: &HashSet<String>,
    group_of: impl Fn(&T) -> AgentGroup,
    status: impl Fn(&T) -> crate::api::schema::AgentStatus,
) -> AgentList<'a, T> {
    if !grouped {
        return AgentList {
            items: rows.iter().map(AgentListItem::Agent).collect(),
            row_items: (0..rows.len()).collect(),
        };
    }
    let mut items = Vec::with_capacity(rows.len() + 4);
    let mut row_items = Vec::with_capacity(rows.len());
    let mut current: Option<(usize, AgentGroup)> = None;
    for row in rows {
        let group = group_of(row);
        let row_status = status(row);
        let heading = match &current {
            Some((heading, active)) if *active == group => *heading,
            _ => {
                let heading = items.len();
                items.push(AgentListItem::Heading {
                    folded: folded.contains(&group.fold_key()),
                    group: group.clone(),
                    count: 0,
                    urgent: row_status,
                });
                current = Some((heading, group));
                heading
            }
        };
        let AgentListItem::Heading {
            count,
            urgent,
            folded,
            ..
        } = &mut items[heading]
        else {
            unreachable!("group heading index");
        };
        *count += 1;
        if status_priority(row_status) > status_priority(*urgent) {
            *urgent = row_status;
        }
        if *folded {
            row_items.push(heading);
        } else {
            row_items.push(items.len());
            items.push(AgentListItem::Agent(row));
        }
    }
    AgentList { items, row_items }
}

pub(super) fn render_agent_heading(
    buffer: &mut Buffer,
    rect: Rect,
    group: &AgentGroup,
    count: usize,
    urgent: crate::api::schema::AgentStatus,
    folded: bool,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    use crate::api::schema::AgentStatus;

    let palette = &config.palette;
    let label_style = match group {
        AgentGroup::Pinned => Style::default().fg(palette.accent),
        AgentGroup::Status(section) => Style::default().fg(status_color(section.status(), palette)),
        AgentGroup::Workspace { .. } => Style::default().fg(palette.subtext0),
    }
    .add_modifier(Modifier::BOLD);
    let mut spans = vec![
        ratatui::text::Span::styled(
            if folded { " ▸ " } else { " ▾ " },
            Style::default().fg(palette.overlay0),
        ),
        ratatui::text::Span::styled(group.label().to_owned(), label_style),
        ratatui::text::Span::styled(format!(" {count}"), Style::default().fg(palette.overlay0)),
    ];
    // A folded group still says whether something inside needs a look; a status
    // heading already names its state.
    if folded
        && !matches!(group, AgentGroup::Status(_))
        && matches!(
            urgent,
            AgentStatus::Blocked | AgentStatus::Done | AgentStatus::Working
        )
    {
        spans.push(ratatui::text::Span::raw(" "));
        spans.push(ratatui::text::Span::styled(
            status_icon(urgent, config.status_indicators),
            Style::default().fg(status_color(urgent, palette)),
        ));
    }
    Paragraph::new(Line::from(spans)).render(rect, buffer);
    hits.agent_groups.push((rect, group.fold_key()));
}

pub(super) fn ordered_agent_pane_ids(
    snapshot: &ClientShellSnapshot,
    order: AgentOrder<'_>,
    endpoint_id: &ClientEndpointId,
) -> Vec<String> {
    if snapshot.agent_view_label.is_some() {
        return snapshot
            .agent_order
            .iter()
            .filter(|pane_id| {
                snapshot
                    .agents
                    .iter()
                    .any(|agent| agent.pane_id == pane_id.as_str())
            })
            .cloned()
            .collect();
    }
    let mut agents = snapshot.agents.iter().collect::<Vec<_>>();
    match order.sort {
        crate::config::AgentPanelSortConfig::Priority => agents.sort_by_key(|agent| {
            (
                std::cmp::Reverse(status_priority(agent.agent_status)),
                std::cmp::Reverse(agent.state_change_seq),
            )
        }),
        crate::config::AgentPanelSortConfig::Spaces => {
            agents.sort_by_key(|agent| workspace_position(snapshot, &agent.workspace_id))
        }
    }
    agents.sort_by_key(|agent| order.pin_rank(endpoint_id, &agent.pane_id));
    agents
        .into_iter()
        .map(|agent| agent.pane_id.clone())
        .collect()
}

/// Sidebar position of a workspace; agents of an unknown workspace sort last.
pub(super) fn workspace_position(snapshot: &ClientShellSnapshot, workspace_id: &str) -> usize {
    snapshot
        .workspaces
        .iter()
        .position(|workspace| workspace.workspace_id == workspace_id)
        .unwrap_or(usize::MAX)
}

pub(super) fn render_agent_panel(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    endpoint_id: &ClientEndpointId,
    ages: Option<&HashMap<String, AgentStatusAge>>,
    config: &ClientShellConfig,
    agent_scroll: &mut usize,
    hits: &mut ShellHitMap,
) {
    if !render_agent_panel_header(
        buffer,
        area,
        snapshot.agent_view_label.as_deref(),
        config,
        hits,
    ) {
        return;
    }

    let rows = agent_rows(snapshot, endpoint_id, ages, config, None);
    let list = local_agent_list(
        &rows,
        snapshot.agent_view_label.as_deref(),
        endpoint_id,
        config,
        agent_body_height(area),
    );
    render_agent_list(
        buffer,
        area,
        &list.items,
        snapshot
            .agent_view_label
            .as_ref()
            .map(|_| " no matching agents"),
        config,
        agent_scroll,
        hits,
        |item| item.lines(|row| row.rows.len()),
        |buffer, rect, item, hits| match item {
            AgentListItem::Heading {
                group,
                count,
                urgent,
                folded,
            } => render_agent_heading(buffer, rect, group, *count, *urgent, *folded, config, hits),
            AgentListItem::Agent(row) => {
                hits.agents.push((rect, row.pane_id.clone()));
                render_agent_row(buffer, rect, row, config);
            }
        },
    );
}

/// The single-machine agent list exactly as the panel draws it.
pub(super) fn local_agent_list<'a>(
    rows: &'a [AgentRow],
    agent_view_label: Option<&str>,
    endpoint_id: &ClientEndpointId,
    config: &ClientShellConfig,
    body_height: u16,
) -> AgentList<'a, AgentRow> {
    agent_list(
        rows,
        agent_groups_shown(agent_view_label, rows, |row| row.rows.len(), body_height),
        &config.folded_agent_groups,
        |row| {
            AgentGroup::of(
                config.agent_panel_sort,
                row.pinned,
                row.status,
                endpoint_id,
                &row.workspace_id,
                || row.workspace_label.clone(),
            )
        },
        |row| row.status,
    )
}

pub(super) fn render_agent_panel_header(
    buffer: &mut Buffer,
    area: Rect,
    agent_view_label: Option<&str>,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) -> bool {
    if area.height == 0 {
        return false;
    }
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        &"─".repeat(area.width as usize),
        Style::default().fg(config.palette.surface_dim),
    );
    if area.height < 2 {
        return false;
    }
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        " agents",
        Style::default()
            .fg(config.palette.overlay0)
            .add_modifier(Modifier::BOLD),
    );
    let sort_label = agent_view_label.unwrap_or(match config.agent_panel_sort {
        crate::config::AgentPanelSortConfig::Spaces => "grouped",
        crate::config::AgentPanelSortConfig::Priority => "priority",
    });
    let sort_width = display_width(sort_label).min(area.width as usize) as u16;
    let sort_rect = Rect::new(
        area.right().saturating_sub(sort_width),
        area.y + 1,
        sort_width,
        1,
    );
    hits.agent_sort_toggle = if config.mouse_capture && agent_view_label.is_none() {
        sort_rect
    } else {
        Rect::default()
    };
    put_text(
        buffer,
        sort_rect.x,
        sort_rect.y,
        sort_rect.width,
        sort_label,
        Style::default()
            .fg(if agent_view_label.is_some() {
                config.palette.accent
            } else {
                config.palette.overlay0
            })
            .add_modifier(Modifier::BOLD),
    );
    true
}

/// Blank rows after each list item: `row_gap` between items, plus `group_gap`
/// above every heading but the first, and none after the last item.
pub(super) fn agent_list_gaps<T>(
    items: &[AgentListItem<'_, T>],
    config: &ClientShellConfig,
) -> Vec<u16> {
    (0..items.len())
        .map(|index| match items.get(index + 1) {
            None => 0,
            Some(AgentListItem::Heading { .. }) => config
                .agents
                .row_gap
                .saturating_add(config.agents.group_gap),
            Some(AgentListItem::Agent(_)) => config.agents.row_gap,
        })
        .collect()
}

pub(super) fn render_agent_list<'a, R>(
    buffer: &mut Buffer,
    area: Rect,
    rows: &[AgentListItem<'a, R>],
    empty_message: Option<&str>,
    config: &ClientShellConfig,
    agent_scroll: &mut usize,
    hits: &mut ShellHitMap,
    row_lines: impl Fn(&AgentListItem<'a, R>) -> usize,
    mut render_row: impl FnMut(&mut Buffer, Rect, &AgentListItem<'a, R>, &mut ShellHitMap),
) {
    let body = Rect::new(
        area.x,
        area.y.saturating_add(3),
        area.width,
        agent_body_height(area),
    );
    hits.agent_body = body;
    if body.is_empty() || rows.is_empty() {
        *agent_scroll = 0;
        if let Some(message) = empty_message.filter(|_| !body.is_empty()) {
            put_text(
                buffer,
                body.x,
                body.y,
                body.width,
                message,
                Style::default()
                    .fg(config.palette.overlay0)
                    .add_modifier(Modifier::DIM),
            );
        }
        return;
    }

    let row_heights = rows
        .iter()
        .map(|row| row_lines(row).max(1).min(u16::MAX as usize) as u16)
        .collect::<Vec<_>>();
    let gaps = agent_list_gaps(rows, config);
    let metrics =
        super::scroll::list_scroll_metrics(&row_heights, &gaps, body.height, *agent_scroll);
    hits.agent_max_scroll = metrics.max_offset_from_bottom;
    hits.agent_scroll_metrics = Some(metrics);
    *agent_scroll = metrics
        .max_offset_from_bottom
        .saturating_sub(metrics.offset_from_bottom);
    let show_scrollbar = metrics.max_offset_from_bottom > 0 && body.width > 1;
    let content_width = body.width.saturating_sub(u16::from(show_scrollbar));
    let mut y = body.y;
    for (index, row) in rows.iter().enumerate().skip(*agent_scroll) {
        let height = row_heights[index].min(body.height);
        if y.saturating_add(height) > body.bottom() {
            break;
        }
        let rect = Rect::new(body.x, y, content_width, height);
        render_row(buffer, rect, row, hits);
        y = y.saturating_add(height).saturating_add(gaps[index]);
    }

    if show_scrollbar {
        let track = Rect::new(body.right().saturating_sub(1), body.y, 1, body.height);
        hits.agent_scrollbar = track;
        super::scroll::render_list_scrollbar(buffer, track, metrics, &config.palette);
    }
}

pub(super) fn agent_rows(
    snapshot: &ClientShellSnapshot,
    endpoint_id: &ClientEndpointId,
    ages: Option<&HashMap<String, AgentStatusAge>>,
    config: &ClientShellConfig,
    machine: Option<&str>,
) -> Vec<AgentRow> {
    ordered_agent_pane_ids(snapshot, config.agent_order(), endpoint_id)
        .into_iter()
        .filter_map(|pane_id| agent_row(snapshot, endpoint_id, ages, &pane_id, config, machine))
        .collect()
}

pub(super) fn agent_row(
    snapshot: &ClientShellSnapshot,
    endpoint_id: &ClientEndpointId,
    ages: Option<&HashMap<String, AgentStatusAge>>,
    pane_id: &str,
    config: &ClientShellConfig,
    machine: Option<&str>,
) -> Option<AgentRow> {
    let agent = snapshot
        .agents
        .iter()
        .find(|agent| agent.pane_id == pane_id)?;
    let workspace = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == agent.workspace_id)?;
    let tab = snapshot.tabs.iter().find(|tab| tab.tab_id == agent.tab_id);
    let pane = snapshot
        .panes
        .iter()
        .find(|pane| pane.pane_id == agent.pane_id);
    let tab_count = snapshot
        .tabs
        .iter()
        .filter(|candidate| candidate.workspace_id == agent.workspace_id)
        .count();
    let tab_label = tab
        .filter(|tab| tab_count > 1 || tab.custom_label)
        .map(|tab| tab.label.as_str());
    let agent_label = agent
        .display_agent
        .as_deref()
        .or(agent.name.as_deref())
        .or(agent.agent.as_deref())
        .or(agent.title.as_deref());
    let labels = agent
        .state_labels
        .iter()
        .cloned()
        .collect::<HashMap<_, _>>();
    let tokens = agent.tokens.iter().cloned().collect::<HashMap<_, _>>();
    let state_text = labels
        .get(status_text(agent.agent_status))
        .map(String::as_str)
        .unwrap_or_else(|| sidebar_status_text(agent.agent_status));
    let canonical_agent = agent
        .agent
        .as_deref()
        .and_then(crate::detect::parse_agent_label);
    let state_age = ages
        .and_then(|ages| ages.get(&agent.pane_id))
        .and_then(|age| format_state_age(age, agent.agent_status, std::time::Instant::now()));
    let rows = crate::ui::sidebar_agent_rows(
        &config.agents,
        crate::ui::AgentTokenContext {
            machine,
            workspace: &workspace.label,
            tab: tab_label,
            pane: agent
                .title
                .as_deref()
                .or_else(|| pane.and_then(|pane| pane.label.as_deref())),
            agent_label,
            terminal_title: agent.terminal_title.as_deref(),
            terminal_title_stripped: agent.terminal_title_stripped.as_deref(),
            canonical_agent,
            tokens: &tokens,
            state_age: state_age.as_deref(),
        },
        state_text,
    );
    Some(AgentRow {
        pane_id: agent.pane_id.clone(),
        workspace_id: workspace.workspace_id.clone(),
        workspace_label: workspace.label.clone(),
        status: agent.agent_status,
        focused: agent.focused,
        pinned: config.agent_pinned(endpoint_id, &agent.pane_id)
            && snapshot.agent_view_label.is_none(),
        rows,
    })
}

pub(super) fn render_agent_row(
    buffer: &mut Buffer,
    rect: Rect,
    row: &AgentRow,
    config: &ClientShellConfig,
) {
    let palette = &config.palette;
    let row_style = if row.focused {
        Style::default().bg(palette.active_row_bg)
    } else {
        Style::default()
    };
    let name_style = if row.focused {
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(palette.subtext0)
            .add_modifier(Modifier::BOLD)
    };
    let status_style = Style::default().fg(status_color(row.status, palette));
    let secondary = Style::default().fg(palette.overlay0);
    let icon = (
        status_icon(row.status, config.status_indicators),
        Style::default().fg(status_color(row.status, palette)),
    );
    let rows = if row.rows.is_empty() {
        vec![vec![crate::ui::ResolvedToken {
            kind: crate::ui::ResolvedTokenKind::StateIcon,
            style: Default::default(),
        }]]
    } else {
        row.rows.clone()
    };
    for (index, tokens) in rows.iter().take(rect.height as usize).enumerate() {
        let indent = if index == 0 { 1 } else { 3 };
        let mut spans = vec![ratatui::text::Span::raw(" ".repeat(indent))];
        spans.extend(crate::ui::resolved_token_spans(
            tokens,
            icon,
            status_style,
            name_style,
            secondary,
            secondary,
            palette,
            rect.width.saturating_sub(indent as u16) as usize,
        ));
        Paragraph::new(Line::from(spans)).style(row_style).render(
            Rect::new(rect.x, rect.y + index as u16, rect.width, 1),
            buffer,
        );
    }
}

fn put_text(buffer: &mut Buffer, x: u16, y: u16, width: u16, text: &str, style: Style) {
    for (offset, character) in text.chars().take(width as usize).enumerate() {
        if let Some(cell) = buffer.cell_mut((x + offset as u16, y)) {
            cell.set_char(character).set_style(style);
        }
    }
}

fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

fn sidebar_status_text(status: crate::api::schema::AgentStatus) -> &'static str {
    use crate::api::schema::AgentStatus;
    match status {
        AgentStatus::Blocked => "blocked",
        AgentStatus::Done => "done",
        AgentStatus::Working => "working",
        AgentStatus::Idle | AgentStatus::Unknown => "idle",
    }
}

impl ClientShellState {
    /// The focused pane on the active endpoint, when an agent runs in it.
    pub(super) fn focused_agent_pane(&self) -> Option<(ClientEndpointId, String)> {
        let snapshot = self.snapshot.as_deref()?;
        let pane_id = snapshot.focused_pane_id.as_deref()?;
        snapshot
            .agents
            .iter()
            .any(|agent| agent.pane_id == pane_id)
            .then(|| (self.active_endpoint_id.clone(), pane_id.to_owned()))
    }

    /// Index of the nearest pin above (or below) this pane's pin that the panel shows.
    ///
    /// Pins whose agent is not currently listed (another machine's, or an agent that
    /// exited) are skipped, so moving always changes the visible order.
    pub(super) fn pin_neighbor(
        &self,
        endpoint_id: &ClientEndpointId,
        pane_id: &str,
        down: bool,
    ) -> Option<usize> {
        let pins = &self.config.pinned_agents;
        let index = pins
            .iter()
            .position(|pin| &pin.endpoint_id == endpoint_id && pin.pane_id == pane_id)?;
        let listed = |pin: &AgentPin| {
            self.endpoints.iter().any(|endpoint| {
                endpoint.endpoint_id == pin.endpoint_id
                    && endpoint.snapshot.as_deref().is_some_and(|snapshot| {
                        snapshot
                            .agents
                            .iter()
                            .any(|agent| agent.pane_id == pin.pane_id)
                    })
            })
        };
        if down {
            (index + 1..pins.len()).find(|candidate| listed(&pins[*candidate]))
        } else {
            (0..index).rev().find(|candidate| listed(&pins[*candidate]))
        }
    }

    /// Swap a pin with its nearest listed neighbor. Returns whether the order changed.
    pub(super) fn move_agent_pin(
        &mut self,
        endpoint_id: &ClientEndpointId,
        pane_id: &str,
        down: bool,
    ) -> bool {
        let Some(neighbor) = self.pin_neighbor(endpoint_id, pane_id, down) else {
            return false;
        };
        let Some(index) = self
            .config
            .pinned_agents
            .iter()
            .position(|pin| &pin.endpoint_id == endpoint_id && pin.pane_id == pane_id)
        else {
            return false;
        };
        self.config.pinned_agents.swap(index, neighbor);
        true
    }

    /// Fold key of the agent panel group that holds the focused agent.
    pub(super) fn focused_agent_group_key(&self) -> Option<String> {
        let snapshot = self.snapshot.as_deref()?;
        if snapshot.agent_view_label.is_some() {
            return None;
        }
        let pane_id = snapshot.focused_pane_id.as_deref()?;
        let agent = snapshot
            .agents
            .iter()
            .find(|agent| agent.pane_id == pane_id)?;
        Some(
            AgentGroup::of(
                self.config.agent_panel_sort,
                self.config.agent_pinned(&self.active_endpoint_id, pane_id),
                agent.agent_status,
                &self.active_endpoint_id,
                &agent.workspace_id,
                String::new,
            )
            .fold_key(),
        )
    }
}
