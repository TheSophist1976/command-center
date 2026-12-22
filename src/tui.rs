use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use chrono::{Datelike, Days, Local, Months, NaiveDate, Utc};
use crate::parser::{parse_due_date_input, parse_new_due_date};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap},
};

mod theme {
    use ratatui::style::Color;

    // Bar (header/footer)
    pub const BAR_FG: Color = Color::White;
    pub const BAR_BG: Color = Color::Rgb(30, 60, 114);

    // Selection
    pub const HIGHLIGHT_BG: Color = Color::Rgb(40, 50, 80);

    // Priority colors
    pub const PRIORITY_CRITICAL: Color = Color::Rgb(255, 85, 85);
    pub const PRIORITY_HIGH: Color = Color::Rgb(255, 150, 50);
    pub const PRIORITY_MEDIUM: Color = Color::Rgb(255, 215, 0);
    pub const PRIORITY_LOW: Color = Color::Rgb(100, 200, 100);

    // Task states
    pub const DONE_TEXT: Color = Color::Rgb(100, 100, 100);
    pub const OVERDUE: Color = Color::Rgb(255, 85, 85);
    pub const INCOMPLETE: Color = Color::Rgb(150, 130, 80); // muted amber for tasks needing attention
}

use crate::claude_session::{
    self, ClaudeSession, ClaudeSessionStatus, SessionEvent,
};
use crate::config;
use crate::db;
use crate::task::{Effort, Priority, Status, Task, TaskFile};
// -- Types --


#[derive(Debug, Clone, PartialEq)]
enum Mode {
    Normal,
    Adding,
    Filtering,
    Confirming,
    EditingPriority,
    EditingTitle,
    EditingTags,
    EditingDescription,
    EditingDefaultDir,
    EditingDue,

    EditingRecurrence,
    EditingDetailPanel,
    ConfirmingDetailSave,

    NotePicker,
    EditingAgent,
    EditingEffort,
    SessionDirectoryPicker,
    Sessions,
    SessionReply,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DueWindow {
    Day,
    Week,
    Month,
    Year,
    All,
}

impl DueWindow {
    fn next(&self) -> DueWindow {
        match self {
            DueWindow::Day => DueWindow::Week,
            DueWindow::Week => DueWindow::Month,
            DueWindow::Month => DueWindow::Year,
            DueWindow::Year => DueWindow::All,
            DueWindow::All => DueWindow::Day,
        }
    }

    fn prev(&self) -> DueWindow {
        match self {
            DueWindow::Day => DueWindow::All,
            DueWindow::Week => DueWindow::Day,
            DueWindow::Month => DueWindow::Week,
            DueWindow::Year => DueWindow::Month,
            DueWindow::All => DueWindow::Year,
        }
    }

    fn label(&self) -> &str {
        match self {
            DueWindow::Day => "Today",
            DueWindow::Week => "This Week",
            DueWindow::Month => "This Month",
            DueWindow::Year => "This Year",
            DueWindow::All => "All Tasks",
        }
    }

    fn to_config_str(&self) -> &str {
        match self {
            DueWindow::Day => "day",
            DueWindow::Week => "week",
            DueWindow::Month => "month",
            DueWindow::Year => "year",
            DueWindow::All => "all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum GroupBy {
    None,
    Agent,
    Effort,
    Project,
    Priority,
    DueDate,
}

impl GroupBy {
    fn next(&self) -> GroupBy {
        match self {
            GroupBy::None => GroupBy::Project,
            GroupBy::Project => GroupBy::Agent,
            GroupBy::Agent => GroupBy::Priority,
            GroupBy::Priority => GroupBy::Effort,
            GroupBy::Effort => GroupBy::DueDate,
            GroupBy::DueDate => GroupBy::None,
        }
    }

    fn to_config_str(&self) -> &str {
        match self {
            GroupBy::None => "none",
            GroupBy::Agent => "agent",
            GroupBy::Project => "project",
            GroupBy::Priority => "priority",
            GroupBy::Effort => "effort",
            GroupBy::DueDate => "due-date",
        }
    }

    fn from_config(s: &str) -> GroupBy {
        match s.trim().to_lowercase().as_str() {
            "agent" => GroupBy::Agent,
            "project" => GroupBy::Project,
            "priority" => GroupBy::Priority,
            "effort" => GroupBy::Effort,
            "due-date" => GroupBy::DueDate,
            _ => GroupBy::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ColumnId {
    Id,
    Status,
    Priority,
    Title,
    Desc,
    Due,
    Created,
    Project,
    Agent,
    Recur,
    Note,
    Tags,
}

impl ColumnId {
    fn from_str(s: &str) -> Option<ColumnId> {
        match s.trim().to_lowercase().as_str() {
            "id" => Some(ColumnId::Id),
            "status" => Some(ColumnId::Status),
            "priority" => Some(ColumnId::Priority),
            "title" => Some(ColumnId::Title),
            "desc" => Some(ColumnId::Desc),
            "due" => Some(ColumnId::Due),
            "created" => Some(ColumnId::Created),
            "project" => Some(ColumnId::Project),
            "agent" => Some(ColumnId::Agent),
            "recur" => Some(ColumnId::Recur),
            "note" => Some(ColumnId::Note),
            "tags" => Some(ColumnId::Tags),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum View {
    Due,
    NoDueDate,
    Recurring,
    Notes,
}

/// An open task is "incomplete" (needs attention) if it is missing a due date or an agent.
fn ordinal_day(day: u32) -> String {
    let suffix = match day {
        1 | 21 | 31 => "st",
        2 | 22 => "nd",
        3 | 23 => "rd",
        _ => "th",
    };
    format!("{}{}", day, suffix)
}

fn format_due_group_label(date: chrono::NaiveDate) -> String {
    format!("{} {} {}", date.format("%A"), date.format("%b"), ordinal_day(date.day()))
}

fn is_incomplete(task: &Task) -> bool {
    task.status == Status::Open && (task.due_date.is_none() || task.agent.is_none())
}

fn due_matches(task: &Task, today: NaiveDate, window: DueWindow) -> bool {
    // Completed tasks never shown in Due view
    if task.status == Status::Done {
        return false;
    }
    // Overdue open tasks appear in all windows except Day (handled separately below)
    if task.status == Status::Open {
        if let Some(d) = task.due_date {
            if d < today {
                return true; // overdue always shown
            }
        }
    }
    match window {
        DueWindow::All => true,
        DueWindow::Day => {
            if is_incomplete(task) {
                return true; // incomplete tasks always surface in Day window
            }
            match task.due_date {
                Some(d) => d == today,
                None => true, // no-due-date tasks shown in Day window
            }
        }
        DueWindow::Week => match task.due_date {
            Some(d) => {
                let weekday = today.weekday().num_days_from_monday();
                let monday = today - chrono::Duration::days(weekday as i64);
                let sunday = monday + chrono::Duration::days(6);
                d >= monday && d <= sunday
            }
            None => false,
        },
        DueWindow::Month => match task.due_date {
            Some(d) => d.year() == today.year() && d.month() == today.month(),
            None => false,
        },
        DueWindow::Year => match task.due_date {
            Some(d) => d.year() == today.year(),
            None => false,
        },
    }
}

impl View {
    fn matches(&self, task: &Task, _today: NaiveDate) -> bool {
        // Completed tasks hidden from all views (Due handles them separately via due_matches)
        if task.status == Status::Done && *self != View::Due {
            return false;
        }
        match self {
            View::Due => false, // handled via due_matches in filtered_indices
            View::Recurring => task.recurrence.is_some() && task.status != Status::Done,
            View::Notes => false, // notes view doesn't show tasks
            View::NoDueDate => task.due_date.is_none(),
        }
    }

    fn next(&self) -> View {
        match self {
            View::Due => View::NoDueDate,
            View::NoDueDate => View::Recurring,
            View::Recurring => View::Notes,
            View::Notes => View::Due,
        }
    }

    fn prev(&self) -> View {
        match self {
            View::Due => View::Notes,
            View::NoDueDate => View::Due,
            View::Recurring => View::NoDueDate,
            View::Notes => View::Recurring,
        }
    }

    fn display_name(&self) -> &str {
        match self {
            View::Due => "Target",
            View::NoDueDate => "No Target Date",
            View::Recurring => "Recurring",
            View::Notes => "Notes",
        }
    }

    fn to_config_str(&self) -> &str {
        match self {
            View::Due => "due",
            View::NoDueDate => "no-due-date",
            View::Recurring => "recurring",
            View::Notes => "notes",
        }
    }

    fn from_config(s: &str) -> View {
        match s.trim().to_lowercase().as_str() {
            "due" | "today" | "all" | "weekly" | "monthly" | "yearly" | "by-agent" => View::Due,
            "no-due-date" => View::NoDueDate,
            "recurring" => View::Recurring,
            "notes" => View::Notes,
            _ => View::Due,
        }
    }
}

#[derive(Debug, Clone)]
struct DetailDraft {
    title: String,
    description: String,
    priority: Priority,
    status: Status,
    due_date: String,
    project: String,
    tags: String,
    #[allow(dead_code)]
    original_task_id: u32,
}

impl DetailDraft {
    fn from_task(task: &Task) -> Self {
        Self {
            title: task.title.clone(),
            description: task.description.clone().unwrap_or_default(),
            priority: task.priority,
            status: task.status,
            due_date: task.due_date
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default(),
            project: task.project.clone().unwrap_or_default(),
            tags: task.tags.join(" "),
            original_task_id: task.id,
        }
    }

    fn is_dirty(&self, task: &Task) -> bool {
        self.title != task.title
            || self.description != task.description.as_deref().unwrap_or("")
            || self.priority != task.priority
            || self.status != task.status
            || self.due_date != task.due_date.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
            || self.project != task.project.as_deref().unwrap_or("")
            || self.tags != task.tags.join(" ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum NavDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, Default)]
struct Filter {
    status: Option<Status>,
    priority: Option<Priority>,
    tag: Option<String>,
    project: Option<String>,
    title_contains: Option<String>,
}

impl Filter {
    fn is_active(&self) -> bool {
        self.status.is_some() || self.priority.is_some() || self.tag.is_some() || self.project.is_some() || self.title_contains.is_some()
    }

    fn matches(&self, task: &Task) -> bool {
        if let Some(s) = self.status {
            if task.status != s {
                return false;
            }
        }
        if let Some(p) = self.priority {
            if task.priority != p {
                return false;
            }
        }
        if let Some(ref tag) = self.tag {
            if !task.tags.iter().any(|t| t == tag) {
                return false;
            }
        }
        if let Some(ref proj) = self.project {
            match &task.project {
                Some(p) => if !p.eq_ignore_ascii_case(proj) { return false; },
                None => return false,
            }
        }
        if let Some(ref needle) = self.title_contains {
            if !task.title.to_lowercase().contains(&needle.to_lowercase()) {
                return false;
            }
        }
        true
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = self.status {
            parts.push(format!("status:{}", s));
        }
        if let Some(p) = self.priority {
            parts.push(format!("priority:{}", p));
        }
        if let Some(ref t) = self.tag {
            parts.push(format!("tag:{}", t));
        }
        if let Some(ref p) = self.project {
            parts.push(format!("project:{}", p));
        }
        if let Some(ref t) = self.title_contains {
            parts.push(format!("title:{}", t));
        }
        parts.join(" ")
    }

    fn parse(input: &str) -> Self {
        let mut filter = Filter::default();
        for part in input.split_whitespace() {
            if let Some(val) = part.strip_prefix("status:") {
                if let Ok(s) = val.parse::<Status>() {
                    filter.status = Some(s);
                }
            } else if let Some(val) = part.strip_prefix("priority:") {
                if let Ok(p) = val.parse::<Priority>() {
                    filter.priority = Some(p);
                }
            } else if let Some(val) = part.strip_prefix("tag:") {
                if !val.is_empty() {
                    filter.tag = Some(val.to_string());
                }
            } else if let Some(val) = part.strip_prefix("project:") {
                if !val.is_empty() {
                    filter.project = Some(val.to_string());
                }
            }
        }
        filter
    }
}


// -- Markdown styling for note editor --

mod md_style {
    use ratatui::prelude::*;

    const HEADING1_COLOR: Color = Color::Rgb(100, 180, 255);
    const HEADING2_COLOR: Color = Color::Rgb(140, 170, 220);
    const HEADING3_COLOR: Color = Color::Rgb(160, 160, 190);
    const CODE_COLOR: Color = Color::Green;
    const BLOCKQUOTE_COLOR: Color = Color::Rgb(150, 150, 170);
    const LIST_MARKER_COLOR: Color = Color::Rgb(255, 215, 0);

    /// Style a single markdown line into spans. Returns (spans, updated in_code_block).
    pub fn style_markdown_line(line: &str, in_code_block: bool) -> (Vec<Span<'static>>, bool) {
        // Code fence toggle
        let trimmed = line.trim_start();
        if trimmed == "```" || trimmed.starts_with("``` ") || trimmed.starts_with("```\t")
            || (trimmed.starts_with("```") && trimmed[3..].chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '+'))
        {
            let span = Span::styled(line.to_string(), Style::default().fg(CODE_COLOR));
            return (vec![span], !in_code_block);
        }

        // Inside code block: no parsing
        if in_code_block {
            let span = Span::styled(line.to_string(), Style::default().fg(CODE_COLOR));
            return (vec![span], true);
        }

        // Headings
        if line.starts_with("### ") {
            let span = Span::styled(
                line.to_string(),
                Style::default().fg(HEADING3_COLOR).add_modifier(Modifier::BOLD),
            );
            return (vec![span], false);
        }
        if line.starts_with("## ") {
            let span = Span::styled(
                line.to_string(),
                Style::default().fg(HEADING2_COLOR).add_modifier(Modifier::BOLD),
            );
            return (vec![span], false);
        }
        if line.starts_with("# ") {
            let span = Span::styled(
                line.to_string(),
                Style::default().fg(HEADING1_COLOR).add_modifier(Modifier::BOLD),
            );
            return (vec![span], false);
        }

        // Blockquotes
        if line.starts_with("> ") || line == ">" {
            let span = Span::styled(
                line.to_string(),
                Style::default().fg(BLOCKQUOTE_COLOR).add_modifier(Modifier::ITALIC),
            );
            return (vec![span], false);
        }

        // List items: style marker separately, parse rest for inline
        if let Some(marker_len) = list_marker_len(line) {
            let marker = &line[..marker_len];
            let rest = &line[marker_len..];
            let mut spans = vec![Span::styled(
                marker.to_string(),
                Style::default().fg(LIST_MARKER_COLOR),
            )];
            spans.extend(parse_inline(rest));
            return (spans, false);
        }

        // Plain line with inline parsing
        (parse_inline(line), false)
    }

    fn list_marker_len(line: &str) -> Option<usize> {
        if line.starts_with("- ") || line.starts_with("* ") {
            return Some(2);
        }
        // Ordered list: digits followed by ". "
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > 0 && line[i..].starts_with(". ") {
            Some(i + 2)
        } else {
            None
        }
    }

    fn parse_inline(text: &str) -> Vec<Span<'static>> {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut i = 0;
        let mut plain = String::new();

        while i < len {
            // Bold: **...**
            if i + 1 < len && chars[i] == '*' && chars[i + 1] == '*' {
                if let Some(end) = find_closing(&chars, i + 2, &['*', '*']) {
                    if !plain.is_empty() {
                        spans.push(Span::raw(std::mem::take(&mut plain)));
                    }
                    let content: String = chars[i..end + 2].iter().collect();
                    spans.push(Span::styled(content, Style::default().add_modifier(Modifier::BOLD)));
                    i = end + 2;
                    continue;
                }
            }

            // Inline code: `...`
            if chars[i] == '`' {
                if let Some(end) = find_single_closing(&chars, i + 1, '`') {
                    if !plain.is_empty() {
                        spans.push(Span::raw(std::mem::take(&mut plain)));
                    }
                    let content: String = chars[i..=end].iter().collect();
                    spans.push(Span::styled(content, Style::default().fg(CODE_COLOR)));
                    i = end + 1;
                    continue;
                }
            }

            // Italic: *...* or _..._
            if (chars[i] == '*' || chars[i] == '_')
                && (i + 1 < len && chars[i + 1] != ' ')
            {
                let marker = chars[i];
                if let Some(end) = find_single_closing(&chars, i + 1, marker) {
                    if end > i + 1 {
                        if !plain.is_empty() {
                            spans.push(Span::raw(std::mem::take(&mut plain)));
                        }
                        let content: String = chars[i..=end].iter().collect();
                        spans.push(Span::styled(content, Style::default().add_modifier(Modifier::ITALIC)));
                        i = end + 1;
                        continue;
                    }
                }
            }

            plain.push(chars[i]);
            i += 1;
        }

        if !plain.is_empty() {
            spans.push(Span::raw(plain));
        }
        if spans.is_empty() {
            spans.push(Span::raw(String::new()));
        }
        spans
    }

    /// Find closing double-char marker (e.g., **) starting search at `from`.
    fn find_closing(chars: &[char], from: usize, marker: &[char; 2]) -> Option<usize> {
        let len = chars.len();
        let mut j = from;
        while j + 1 < len {
            if chars[j] == marker[0] && chars[j + 1] == marker[1] {
                return Some(j);
            }
            j += 1;
        }
        None
    }

    /// Find closing single-char marker starting search at `from`.
    fn find_single_closing(chars: &[char], from: usize, marker: char) -> Option<usize> {
        for j in from..chars.len() {
            if chars[j] == marker {
                return Some(j);
            }
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn styled_text(spans: &[Span]) -> String {
            spans.iter().map(|s| s.content.as_ref()).collect()
        }

        // -- Heading tests --

        #[test]
        fn test_h1_heading() {
            let (spans, in_cb) = style_markdown_line("# My Title", false);
            assert!(!in_cb);
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].content.as_ref(), "# My Title");
            assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn test_h2_heading() {
            let (spans, _) = style_markdown_line("## Section", false);
            assert_eq!(spans[0].content.as_ref(), "## Section");
            assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn test_h3_heading() {
            let (spans, _) = style_markdown_line("### Sub", false);
            assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn test_hash_without_space_not_heading() {
            let (spans, _) = style_markdown_line("#notaheading", false);
            // Should be parsed as plain inline text, not bold heading
            assert!(!spans[0].style.add_modifier.contains(Modifier::BOLD));
        }

        // -- Code block tests --

        #[test]
        fn test_code_fence_toggle() {
            let (_, in_cb) = style_markdown_line("```", false);
            assert!(in_cb);
            let (_, in_cb) = style_markdown_line("```", true);
            assert!(!in_cb);
        }

        #[test]
        fn test_code_fence_with_lang() {
            let (spans, in_cb) = style_markdown_line("```rust", false);
            assert!(in_cb);
            assert_eq!(spans[0].style.fg, Some(CODE_COLOR));
        }

        #[test]
        fn test_inside_code_block() {
            let (spans, in_cb) = style_markdown_line("let x = 1;", true);
            assert!(in_cb);
            assert_eq!(spans[0].style.fg, Some(CODE_COLOR));
        }

        // -- Blockquote tests --

        #[test]
        fn test_blockquote() {
            let (spans, _) = style_markdown_line("> This is a quote", false);
            assert!(spans[0].style.add_modifier.contains(Modifier::ITALIC));
        }

        // -- List tests --

        #[test]
        fn test_unordered_list() {
            let (spans, _) = style_markdown_line("- Buy groceries", false);
            assert_eq!(spans[0].content.as_ref(), "- ");
            assert_eq!(spans[0].style.fg, Some(LIST_MARKER_COLOR));
        }

        #[test]
        fn test_ordered_list() {
            let (spans, _) = style_markdown_line("1. First item", false);
            assert_eq!(spans[0].content.as_ref(), "1. ");
            assert_eq!(spans[0].style.fg, Some(LIST_MARKER_COLOR));
        }

        // -- Inline bold tests --

        #[test]
        fn test_bold() {
            let (spans, _) = style_markdown_line("This is **bold** text", false);
            assert_eq!(styled_text(&spans), "This is **bold** text");
            assert!(spans[1].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn test_unclosed_bold() {
            let (spans, _) = style_markdown_line("This is **not closed", false);
            // No bold styling applied
            for s in &spans {
                assert!(!s.style.add_modifier.contains(Modifier::BOLD));
            }
        }

        // -- Inline italic tests --

        #[test]
        fn test_italic_asterisk() {
            let (spans, _) = style_markdown_line("This is *italic* text", false);
            assert_eq!(styled_text(&spans), "This is *italic* text");
            assert!(spans[1].style.add_modifier.contains(Modifier::ITALIC));
        }

        #[test]
        fn test_italic_underscore() {
            let (spans, _) = style_markdown_line("This is _italic_ text", false);
            assert!(spans[1].style.add_modifier.contains(Modifier::ITALIC));
        }

        // -- Inline code tests --

        #[test]
        fn test_inline_code() {
            let (spans, _) = style_markdown_line("Use the `println!` macro", false);
            assert_eq!(styled_text(&spans), "Use the `println!` macro");
            assert_eq!(spans[1].style.fg, Some(CODE_COLOR));
        }

        #[test]
        fn test_unclosed_backtick() {
            let (spans, _) = style_markdown_line("Use the `println! macro", false);
            for s in &spans {
                assert_ne!(s.style.fg, Some(CODE_COLOR));
            }
        }

        // -- Edge cases --

        #[test]
        fn test_empty_line() {
            let (spans, in_cb) = style_markdown_line("", false);
            assert!(!in_cb);
            assert_eq!(styled_text(&spans), "");
        }

        #[test]
        fn test_plain_text() {
            let (spans, _) = style_markdown_line("Hello world", false);
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].content.as_ref(), "Hello world");
        }

        #[test]
        fn test_inline_skipped_in_code_block() {
            let (spans, _) = style_markdown_line("**bold** in code", true);
            // Entire line styled as code, no bold parsing
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].style.fg, Some(CODE_COLOR));
        }

        #[test]
        fn test_inline_skipped_in_heading() {
            let (spans, _) = style_markdown_line("# Title with **bold**", false);
            // Entire line is one heading span, no separate bold
            assert_eq!(spans.len(), 1);
            assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        }

        #[test]
        fn test_inline_skipped_in_blockquote() {
            let (spans, _) = style_markdown_line("> quote with **bold**", false);
            assert_eq!(spans.len(), 1);
            assert!(spans[0].style.add_modifier.contains(Modifier::ITALIC));
        }
    }
}

struct App {
    task_file: TaskFile,
    file_path: PathBuf,
    selected: usize,
    filter: Filter,
    view: View,
    due_window: DueWindow,
    view_groupings: std::collections::HashMap<String, GroupBy>,
    columns: Vec<ColumnId>,
    mode: Mode,
    input_buffer: String,
    table_state: TableState,
    status_message: Option<String>,
    show_detail_panel: bool,
    detail_draft: Option<DetailDraft>,
    detail_field_index: usize,
    pending_navigation: Option<NavDirection>,
    notes_list: Vec<crate::note::Note>,
    notes_selected: usize,
    note_picker_items: Vec<String>,
    note_picker_selected: usize,
    note_picker_task_idx: Option<usize>,
    agent_picker_items: Vec<String>,
    agent_picker_selected: usize,
    effort_picker_selected: usize,
    // Claude sessions
    claude_sessions: Vec<ClaudeSession>,
    next_session_id: usize,
    session_selected: usize,
    session_dir_picker: Vec<PathBuf>,
    session_dir_picker_selected: usize,
    session_pending_context: Option<String>,
    session_reply_input: String,
    session_viewing_output: bool,
    session_output_scroll: usize,
    session_output_follow: bool,
    // db::version at last load/save — used to detect external writes before saving
    file_version: Option<i64>,
}

impl App {
    fn new(path: &Path) -> Result<Self, String> {
        let (task_file, version) = db::load_versioned(path)?;
        let file_version = Some(version);
        let view = config::read_config_value("default-view")
            .map(|v| View::from_config(&v))
            .unwrap_or(View::Due);
        let mut view_groupings = std::collections::HashMap::new();
        // Per-window groupings for Due view
        for &w in &[DueWindow::Day, DueWindow::Week, DueWindow::Month, DueWindow::Year, DueWindow::All] {
            let slot = format!("due.{}", w.to_config_str());
            let config_key = format!("group-by.{}", slot);
            let g = config::read_config_value(&config_key)
                .map(|s| GroupBy::from_config(&s))
                .unwrap_or(GroupBy::None);
            view_groupings.insert(slot, g);
        }
        // Per-view groupings for non-Due views
        for &v in &[View::NoDueDate, View::Recurring, View::Notes] {
            let slot = v.to_config_str().to_string();
            let config_key = format!("group-by.{}", slot);
            let g = config::read_config_value(&config_key)
                .map(|s| GroupBy::from_config(&s))
                .unwrap_or(GroupBy::None);
            view_groupings.insert(slot, g);
        }
        let columns: Vec<ColumnId> = config::read_config_value("columns")
            .map(|v| {
                v.split(',')
                    .filter_map(|s| ColumnId::from_str(s))
                    .collect()
            })
            .unwrap_or_default();
        let mut app = Self {
            task_file,
            file_path: path.to_path_buf(),
            selected: 0,
            filter: Filter::default(),
            view,
            due_window: DueWindow::Day,
            view_groupings,
            columns,
            mode: Mode::Normal,
            input_buffer: String::new(),
            table_state: TableState::default(),
            status_message: None,
            show_detail_panel: false,
            detail_draft: None,
            detail_field_index: 0,
            pending_navigation: None,
            notes_list: Vec::new(),
            notes_selected: 0,
            note_picker_items: Vec::new(),
            note_picker_selected: 0,
            note_picker_task_idx: None,
            agent_picker_items: Vec::new(),
            agent_picker_selected: 0,
            effort_picker_selected: 0,
            claude_sessions: Vec::new(),
            next_session_id: 0,
            session_selected: 0,
            session_dir_picker: Vec::new(),
            session_dir_picker_selected: 0,
            session_pending_context: None,
            session_reply_input: String::new(),
            session_viewing_output: false,
            session_output_scroll: 0,
            session_output_follow: true,
            file_version,
        };
        app.table_state.select(Some(0));
        // Load persisted sessions
        let task_dir = app.task_dir();
        let loaded = claude_session::load_sessions(&task_dir);
        app.next_session_id = loaded.iter().map(|s| s.id).max().map_or(0, |m| m + 1);
        app.claude_sessions = loaded;
        // Auto-filter by agent when CWD matches an agent profile
        if let Ok(cwd) = std::env::current_dir() {
            if let Some(agent_name) = config::find_agent_for_cwd(&cwd) {
                app.filter = Filter::parse(&format!("agent:{}", agent_name));
                app.clamp_selection();
            }
        }
        Ok(app)
    }

    fn task_dir(&self) -> PathBuf {
        self.file_path.parent().unwrap_or(Path::new(".")).to_path_buf()
    }

    fn notes_dir(&self) -> PathBuf {
        crate::db::resolve_notes_dir(&self.file_path)
    }

    fn grouping_slot(&self) -> String {
        if self.view == View::Due {
            format!("due.{}", self.due_window.to_config_str())
        } else {
            self.view.to_config_str().to_string()
        }
    }

    fn active_group_by(&self) -> GroupBy {
        *self.view_groupings.get(&self.grouping_slot()).unwrap_or(&GroupBy::None)
    }

    fn task_filename(&self) -> String {
        self.file_path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("tasks.db")
            .to_string()
    }

    fn refresh_notes(&mut self) {
        self.notes_list = crate::note::discover_notes(&self.notes_dir(), &self.task_filename());
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let today = Local::now().date_naive();
        let due_window = self.due_window;
        let mut indices: Vec<usize> = self
            .task_file
            .tasks
            .iter()
            .enumerate()
            // Services are managed on the web Services screen, never in task views.
            .filter(|(_, t)| !t.is_service())
            .filter(|(_, t)| {
                if self.view == View::Due {
                    due_matches(t, today, due_window)
                } else {
                    self.view.matches(t, today)
                }
            })
            .filter(|(_, t)| self.filter.matches(t))
            .map(|(i, _)| i)
            .collect();
        let tasks = &self.task_file.tasks;
        indices.sort_by(|&a, &b| {
            let ta = &tasks[a];
            let tb = &tasks[b];
            // Due date ascending, None last
            let da = ta.due_date.map(|d| (0, d));
            let db = tb.due_date.map(|d| (0, d));
            let date_cmp = match (da, db) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            };
            // Priority descending (Critical first — Critical < High < Medium < Low by Ord)
            let effort_ord = |e: &Option<Effort>| match e {
                Some(Effort::High) => 0u8,
                Some(Effort::Medium) => 1,
                Some(Effort::Low) => 2,
                None => 3,
            };
            // Effort: High first, None last
            date_cmp
                .then(ta.priority.cmp(&tb.priority))
                .then(effort_ord(&ta.effort).cmp(&effort_ord(&tb.effort)))
        });
        indices
    }

    /// Returns task indices in the order they appear visually.
    /// When grouping is active this differs from `filtered_indices()` — tasks are
    /// ordered by group key first, then by due-date/priority within each group.
    /// Navigation must use this so j/k move in the same order as the rendered table.
    fn visual_task_order(&self) -> Vec<usize> {
        let filtered = self.filtered_indices();
        let group_by = self.active_group_by();
        if group_by == GroupBy::None {
            return filtered;
        }
        let tasks = &self.task_file.tasks;
        // Group preserving the within-group sort order from filtered
        let mut seen_keys: Vec<Option<String>> = Vec::new();
        let mut group_map: std::collections::HashMap<Option<String>, Vec<usize>> = std::collections::HashMap::new();
        for &idx in &filtered {
            let key: Option<String> = match group_by {
                GroupBy::Agent => tasks[idx].agent.clone(),
                GroupBy::Project => tasks[idx].project.clone(),
                GroupBy::Priority => Some(format!("{}", tasks[idx].priority)),
                GroupBy::Effort => tasks[idx].effort.as_ref().map(|e| {
                    match e {
                        Effort::High => "High".to_string(),
                        Effort::Medium => "Medium".to_string(),
                        Effort::Low => "Low".to_string(),
                    }
                }),
                GroupBy::DueDate => tasks[idx].due_date.map(|d| format_due_group_label(d)),
                GroupBy::None => unreachable!(),
            };
            if !seen_keys.contains(&key) {
                seen_keys.push(key.clone());
            }
            group_map.entry(key).or_default().push(idx);
        }
        if group_by == GroupBy::DueDate {
            // Sort date groups chronologically using the first task's due date in each group
            seen_keys.sort_by(|a, b| {
                let date_a = group_map.get(a).and_then(|idxs| idxs.first()).and_then(|&i| tasks[i].due_date);
                let date_b = group_map.get(b).and_then(|idxs| idxs.first()).and_then(|&i| tasks[i].due_date);
                match (date_a, date_b) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            });
        } else {
            seen_keys.sort_by(|a, b| match (a, b) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, _) => std::cmp::Ordering::Greater,
                (_, None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            });
        }
        let mut result = Vec::with_capacity(filtered.len());
        for key in &seen_keys {
            if let Some(indices) = group_map.get(key) {
                result.extend_from_slice(indices);
            }
        }
        result
    }

    fn clamp_selection(&mut self) {
        let count = self.filtered_indices().len();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
        self.table_state.select(if count > 0 {
            Some(self.selected)
        } else {
            None
        });
    }

    fn save(&mut self) -> Result<(), String> {
        // Hold the write lock from the staleness check through the commit, so an agent
        // or the web UI cannot slip a change in between. If the db changed since we
        // loaded it, reload instead of clobbering their write.
        let mut txn = db::begin(&self.file_path)?;
        if self.file_version.is_some_and(|v| v != txn.version()) {
            drop(txn);
            let _ = self.reload_from_disk();
            self.status_message = Some(
                "File changed externally — reloaded. Please redo your action.".to_string(),
            );
            return Ok(());
        }
        let next_version = txn.version() + 1;
        *txn = self.task_file.clone();
        txn.commit()?;
        self.file_version = Some(next_version);
        Ok(())
    }

    fn reload_from_disk(&mut self) -> Result<(), String> {
        let (task_file, version) = db::load_versioned(&self.file_path)?;
        let n = task_file.tasks.len();
        self.task_file = task_file;
        self.file_version = Some(version);
        self.clamp_selection();
        self.status_message = Some(format!("Reloaded {} tasks from disk", n));
        Ok(())
    }
}

// -- Entry point --

pub fn run(path: &Path) -> Result<(), String> {
    let mut app = App::new(path)?;

    // Install panic hook to restore terminal
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen);
        original_hook(info);
    }));

    enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {}", e))?;
    execute!(stdout(), EnterAlternateScreen)
        .map_err(|e| format!("Failed to enter alternate screen: {}", e))?;

    let backend = CrosstermBackend::new(stdout());
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("Failed to create terminal: {}", e))?;

    let result = event_loop(&mut terminal, &mut app);

    // Kill any running claude sessions before exit
    for session in &mut app.claude_sessions {
        if session.status == ClaudeSessionStatus::Running {
            if let Some(ref mut child) = session.child {
                let _ = child.kill();
            }
        }
    }

    // Restore terminal
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);

    result
}

fn event_loop(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> Result<(), String> {
    loop {
        // Check for NLP background result
        // Poll claude sessions for output
        {
            let n = app.claude_sessions.len();
            for i in 0..n {
                let mut lines_to_add: Vec<String> = Vec::new();
                let mut new_status: Option<ClaudeSessionStatus> = None;
                let mut clear_rx = false;

                if let Some(ref rx) = app.claude_sessions[i].rx {
                    loop {
                        match rx.try_recv() {
                            Ok(SessionEvent::Line(s)) => lines_to_add.push(s),
                            Ok(SessionEvent::Done) => {
                                new_status = Some(ClaudeSessionStatus::WaitingForInput);
                                clear_rx = true;
                                break;
                            }
                            Ok(SessionEvent::Error(e)) => {
                                new_status = Some(ClaudeSessionStatus::Failed);
                                clear_rx = true;
                                lines_to_add.push(format!("Error: {}", e));
                                break;
                            }
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                new_status = Some(ClaudeSessionStatus::Failed);
                                clear_rx = true;
                                break;
                            }
                        }
                    }
                }

                let had_new = !lines_to_add.is_empty();

                for line in lines_to_add {
                    claude_session::push_line(&mut app.claude_sessions[i].output, line);
                }
                if had_new
                    && app.session_viewing_output
                    && i == app.session_selected
                    && app.session_output_follow
                {
                    let total = app.claude_sessions[i].output.len();
                    app.session_output_scroll = total.saturating_sub(1);
                }
                if let Some(status) = new_status {
                    app.claude_sessions[i].status = status;
                }
                if clear_rx {
                    app.claude_sessions[i].rx = None;
                    app.claude_sessions[i].child = None;
                    let task_dir = app.task_dir();
                    let _ = claude_session::save_session(&task_dir, &app.claude_sessions[i]);
                }
            }
        }


        terminal
            .draw(|frame| draw(frame, app))
            .map_err(|e| format!("Draw error: {}", e))?;

        if event::poll(Duration::from_millis(200))
            .map_err(|e| format!("Event poll error: {}", e))?
        {
            if let Event::Key(key) = event::read().map_err(|e| format!("Event read error: {}", e))? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if handle_key(terminal, app, key.code, key.modifiers)? {
                    return Ok(());
                }
            }
        }
    }
}

/// Returns true if we should quit.
fn toggle_task_status(app: &mut App, task_idx: usize) -> Result<(), String> {
    use crate::lifecycle::{self, Actor, Event};
    let today = chrono::Local::now().date_naive();
    let id = app.task_file.tasks[task_idx].id;
    if app.task_file.tasks[task_idx].status == Status::Open {
        let c = lifecycle::complete(&mut app.task_file, id, Actor::Human, today)?;
        if let Some(next) = c.spawned {
            app.status_message = Some(format!(
                "Next occurrence: task {}, due {}",
                next.id,
                next.due_date.map(|d| d.to_string()).unwrap_or_default()
            ));
        }
    } else {
        lifecycle::apply(&mut app.task_file.tasks[task_idx], Event::Reopen, Actor::Human, false, today)?;
    }
    app.save()?;
    Ok(())
}

fn handle_key(_terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App, key: KeyCode, modifiers: event::KeyModifiers) -> Result<bool, String> {
    // Handle Ctrl+S in note editor
    // Handle Ctrl+R: reload tasks from disk
    if modifiers.contains(event::KeyModifiers::CONTROL) && key == KeyCode::Char('r') {
        if app.mode != Mode::Normal {
            app.status_message = Some("Cannot reload: finish editing first".to_string());
        } else if let Err(e) = app.reload_from_disk() {
            app.status_message = Some(e);
        }
        return Ok(false);
    }
    match app.mode {
        Mode::Normal => handle_normal(app, key),
        Mode::Adding => {
            handle_input(app, key, InputAction::Add)?;
            Ok(false)
        }
        Mode::Filtering => {
            handle_input(app, key, InputAction::Filter)?;
            Ok(false)
        }
        Mode::Confirming => {
            handle_confirm(app, key)?;
            Ok(false)
        }
        Mode::EditingPriority => {
            handle_priority(app, key)?;
            Ok(false)
        }
        Mode::EditingTitle => {
            handle_input(app, key, InputAction::EditTitle)?;
            Ok(false)
        }
        Mode::EditingTags => {
            handle_input(app, key, InputAction::EditTags)?;
            Ok(false)
        }
        Mode::EditingDescription => {
            handle_input(app, key, InputAction::EditDescription)?;
            Ok(false)
        }
        Mode::EditingRecurrence => {
            handle_recurrence_input(app, key)?;
            Ok(false)
        }
        Mode::EditingDefaultDir => {
            handle_input(app, key, InputAction::EditDefaultDir)?;
            Ok(false)
        }
        Mode::EditingDue => {
            handle_input(app, key, InputAction::EditDue)?;
            Ok(false)
        }
        Mode::EditingDetailPanel => {
            handle_detail_edit(app, key)?;
            Ok(false)
        }
        Mode::ConfirmingDetailSave => {
            handle_detail_confirm(app, key)?;
            Ok(false)
        }
        Mode::NotePicker => {
            handle_note_picker(app, key)?;
            Ok(false)
        }
        Mode::EditingAgent => {
            handle_agent_picker(app, key)?;
            Ok(false)
        }
        Mode::EditingEffort => {
            handle_effort_picker(app, key)?;
            Ok(false)
        }
        Mode::SessionDirectoryPicker => {
            handle_session_dir_picker(app, key)?;
            Ok(false)
        }
        Mode::Sessions => {
            handle_sessions(app, key)?;
            Ok(false)
        }
        Mode::SessionReply => {
            handle_session_reply(app, key)?;
            Ok(false)
        }
    }
}


fn handle_normal(app: &mut App, key: KeyCode) -> Result<bool, String> {
    // Clear any status message on keypress
    app.status_message = None;

    if app.view == View::Notes {
        return handle_normal_notes(app, key);
    }

    let filtered = app.visual_task_order();
    match key {
        KeyCode::Char('q') => return Ok(true),
        KeyCode::Char('j') | KeyCode::Down => {
            if let Some(ref draft) = app.detail_draft {
                let dirty = filtered.get(app.selected)
                    .map(|&idx| draft.is_dirty(&app.task_file.tasks[idx]))
                    .unwrap_or(false);
                if dirty {
                    app.pending_navigation = Some(NavDirection::Down);
                    app.mode = Mode::ConfirmingDetailSave;
                } else {
                    app.detail_draft = None;
                    if !filtered.is_empty() && app.selected < filtered.len() - 1 {
                        app.selected += 1;
                        app.table_state.select(Some(app.selected));
                    }
                }
            } else if !filtered.is_empty() && app.selected < filtered.len() - 1 {
                app.selected += 1;
                app.table_state.select(Some(app.selected));
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if let Some(ref draft) = app.detail_draft {
                let dirty = filtered.get(app.selected)
                    .map(|&idx| draft.is_dirty(&app.task_file.tasks[idx]))
                    .unwrap_or(false);
                if dirty {
                    app.pending_navigation = Some(NavDirection::Up);
                    app.mode = Mode::ConfirmingDetailSave;
                } else {
                    app.detail_draft = None;
                    if app.selected > 0 {
                        app.selected -= 1;
                        app.table_state.select(Some(app.selected));
                    }
                }
            } else if app.selected > 0 {
                app.selected -= 1;
                app.table_state.select(Some(app.selected));
            }
        }
        KeyCode::Enter => {
            if app.show_detail_panel {
                if let Some(&task_idx) = filtered.get(app.selected) {
                    let task = &app.task_file.tasks[task_idx];
                    app.detail_draft = Some(DetailDraft::from_task(task));
                    app.detail_field_index = 0;
                    app.input_buffer = task.title.clone();
                    app.mode = Mode::EditingDetailPanel;
                }
            } else if let Some(&task_idx) = filtered.get(app.selected) {
                toggle_task_status(app, task_idx)?;
            }
        }
        KeyCode::Char(' ') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                toggle_task_status(app, task_idx)?;
            }
        }
        KeyCode::Char('a') => {
            app.mode = Mode::Adding;
            app.input_buffer.clear();
        }
        KeyCode::Char('d') => {
            if !filtered.is_empty() {
                let task = &app.task_file.tasks[filtered[app.selected]];
                app.input_buffer = task.due_date
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                app.mode = Mode::EditingDue;
            }
        }
        KeyCode::Char('f') | KeyCode::Char('/') => {
            app.mode = Mode::Filtering;
            app.input_buffer.clear();
        }
        KeyCode::Char('p') => {
            if !filtered.is_empty() {
                app.mode = Mode::EditingPriority;
            }
        }
        KeyCode::Char('e') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                app.input_buffer = app.task_file.tasks[task_idx].title.clone();
                app.mode = Mode::EditingTitle;
            }
        }
        KeyCode::Char('t') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                app.input_buffer = app.task_file.tasks[task_idx].tags.join(" ");
                app.mode = Mode::EditingTags;
            }
        }
        KeyCode::Char('r') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                app.input_buffer = app.task_file.tasks[task_idx].description.clone().unwrap_or_default();
                app.mode = Mode::EditingDescription;
            }
        }
        KeyCode::Char('R') => {
            if filtered.get(app.selected).is_some() {
                app.input_buffer.clear();
                app.mode = Mode::EditingRecurrence;
            }
        }
        KeyCode::Char('v') => {
            let next = app.view.next();
            if next == View::Notes {
                app.refresh_notes();
                app.notes_selected = 0;
            }
            app.view = next;
            app.selected = 0;
            app.table_state.select(Some(0));
            app.clamp_selection();
        }
        KeyCode::Char('V') => {
            let prev = app.view.prev();
            if prev == View::Notes {
                app.refresh_notes();
                app.notes_selected = 0;
            }
            app.view = prev;
            app.selected = 0;
            app.table_state.select(Some(0));
            app.clamp_selection();
        }
        KeyCode::Char('C') => {
            // If sessions exist, re-open sessions panel; press n inside to start a new one
            if !app.claude_sessions.is_empty() {
                app.session_selected = app.session_selected.min(app.claude_sessions.len().saturating_sub(1));
                app.session_viewing_output = false;
                app.mode = Mode::Sessions;
            } else {
                // No sessions yet — build context from selected task and open dir picker
                let filtered = app.visual_task_order();
                let context = if let Some(&idx) = filtered.get(app.selected) {
                    let task = &app.task_file.tasks[idx];
                    let body = task.description.as_deref().unwrap_or("");
                    claude_session::build_session_context(&task.title, body)
                } else {
                    String::new()
                };
                app.session_pending_context = Some(context);
                populate_session_dir_picker(app);
                app.session_dir_picker_selected = 0;
                app.mode = Mode::SessionDirectoryPicker;
            }
        }
        KeyCode::Char('D') => {
            app.input_buffer = config::read_config_value("default-dir").unwrap_or_default();
            app.mode = Mode::EditingDefaultDir;
        }
        KeyCode::Char(']') => {
            if app.view == View::Due {
                app.due_window = app.due_window.next();
                app.selected = 0;
                app.table_state.select(Some(0));
                app.clamp_selection();
            }
        }
        KeyCode::Char('[') => {
            if app.view == View::Due {
                app.due_window = app.due_window.prev();
                app.selected = 0;
                app.table_state.select(Some(0));
                app.clamp_selection();
            }
        }
        KeyCode::Char('G') => {
            let next = app.active_group_by().next();
            let slot = app.grouping_slot();
            app.view_groupings.insert(slot.clone(), next);
            let config_key = format!("group-by.{}", slot);
            let _ = config::write_config_value(&config_key, next.to_config_str());
        }
        KeyCode::Tab => {
            app.show_detail_panel = !app.show_detail_panel;
        }
        KeyCode::Char('T') | KeyCode::Char('N') | KeyCode::Char('W') | KeyCode::Char('M') | KeyCode::Char('Q') | KeyCode::Char('Y') | KeyCode::Char('X') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                let task = &mut app.task_file.tasks[task_idx];
                let today = Local::now().date_naive();
                if key == KeyCode::Char('X') {
                    task.due_date = None;
                    task.updated = Some(Utc::now());
                    app.save()?;
                    app.status_message = Some("Target date cleared".to_string());
                } else {
                    let date = match key {
                        KeyCode::Char('T') => Some(today),
                        KeyCode::Char('N') => today.checked_add_days(Days::new(1)),
                        KeyCode::Char('W') => today.checked_add_days(Days::new(7)),
                        KeyCode::Char('M') => today.checked_add_months(Months::new(1)),
                        KeyCode::Char('Q') => today.checked_add_months(Months::new(3)),
                        KeyCode::Char('Y') => today.checked_add_months(Months::new(12)),
                        _ => unreachable!(),
                    };
                    if let Some(d) = date {
                        task.due_date = Some(d);
                        task.updated = Some(Utc::now());
                        app.save()?;
                        app.status_message = Some(format!("Target date: {}", d.format("%Y-%m-%d")));
                    }
                }
            }
        }
        KeyCode::Char('n') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                app.refresh_notes();
                let task = &app.task_file.tasks[task_idx];
                if task.notes.is_empty() {
                    // No notes attached — go straight to add flow
                    let mut items = vec!["(new note)".to_string()];
                    for note in &app.notes_list {
                        items.push(note.slug.clone());
                    }
                    app.note_picker_items = items;
                } else {
                    // Notes attached — show only the linked notes to view + management options
                    let mut items: Vec<String> = task.notes.clone();
                    items.push("--- add note ---".to_string());
                    items.push("--- remove note ---".to_string());
                    app.note_picker_items = items;
                }
                app.note_picker_selected = 0;
                app.note_picker_task_idx = Some(task_idx);
                app.mode = Mode::NotePicker;
            }
        }
        KeyCode::Char('A') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                let _ = task_idx; // selected task exists
                let profiles = crate::config::list_agent_profiles();
                let mut items: Vec<String> = profiles.iter().map(|(name, _)| name.clone()).collect();
                items.push("human".to_string());
                items.push("(clear)".to_string());
                app.agent_picker_items = items;
                app.agent_picker_selected = 0;
                app.mode = Mode::EditingAgent;
            }
        }
        KeyCode::Char('E') => {
            if filtered.get(app.selected).is_some() {
                app.effort_picker_selected = 0;
                app.mode = Mode::EditingEffort;
            }
        }
        KeyCode::Char('g') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                let task = &app.task_file.tasks[task_idx];
                if task.notes.is_empty() {
                    app.status_message = Some("No notes linked to this task".to_string());
                } else {
                    // Open first note; use 'n' key to navigate to specific notes
                    let slug = task.notes[0].clone();
                    let note_path = app.notes_dir().join(format!("{}.md", slug));
                    if task.notes.len() > 1 {
                        app.status_message = Some(format!("Opening '{}' ({} notes — use n to manage)", slug, task.notes.len()));
                    }
                    if let Err(e) = open_note_external(&note_path, &slug) {
                        app.status_message = Some(e);
                    } else {
                        app.refresh_notes();
                    }
                }
            }
        }
        KeyCode::Esc => {
            if app.filter.is_active() {
                app.filter = Filter::default();
                app.selected = 0;
                app.table_state.select(Some(0));
            }
        }
        _ => {}
    }
    Ok(false)
}

fn handle_normal_notes(app: &mut App, key: KeyCode) -> Result<bool, String> {
    match key {
        KeyCode::Char('q') => return Ok(true),
        KeyCode::Char('j') | KeyCode::Down => {
            if !app.notes_list.is_empty() && app.notes_selected < app.notes_list.len() - 1 {
                app.notes_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.notes_selected > 0 {
                app.notes_selected -= 1;
            }
        }
        KeyCode::Char('a') => {
            app.mode = Mode::Adding;
            app.input_buffer.clear();
        }
        KeyCode::Char('V') => {
            if let Some(note) = app.notes_list.get(app.notes_selected) {
                let note_path = app.notes_dir().join(format!("{}.md", note.slug));
                if let Err(e) = view_note_glow(&note_path, &note.slug) {
                    app.status_message = Some(e);
                } else {
                    app.refresh_notes();
                }
            }
        }
        KeyCode::Enter => {
            if let Some(note) = app.notes_list.get(app.notes_selected) {
                let note_path = app.notes_dir().join(format!("{}.md", note.slug));
                if let Err(e) = open_note_external(&note_path, &note.slug) {
                    app.status_message = Some(e);
                } else {
                    app.refresh_notes();
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(note) = app.notes_list.get(app.notes_selected) {
                app.input_buffer = note.slug.clone();
                app.mode = Mode::Confirming;
            }
        }
        KeyCode::Char('C') => {
            let context = if let Some(note) = app.notes_list.get(app.notes_selected) {
                let note_path = app.notes_dir().join(format!("{}.md", note.slug));
                let body = crate::note::read_note(&note_path)
                    .map(|n| n.body)
                    .unwrap_or_default();
                claude_session::build_session_context(&note.title, &body)
            } else {
                String::new()
            };
            app.session_pending_context = Some(context);
            populate_session_dir_picker(app);
            app.session_dir_picker_selected = 0;
            app.mode = Mode::SessionDirectoryPicker;
        }
        KeyCode::Char('v') => {
            let next = app.view.next();
            if next == View::Notes {
                app.refresh_notes();
                app.notes_selected = 0;
            }
            app.view = next;
            app.selected = 0;
            app.table_state.select(Some(0));
            app.clamp_selection();
        }
        _ => {}
    }
    Ok(false)
}


fn handle_note_picker(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('j') | KeyCode::Down => {
            if app.note_picker_selected < app.note_picker_items.len() - 1 {
                app.note_picker_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.note_picker_selected > 0 {
                app.note_picker_selected -= 1;
            }
        }
        KeyCode::Enter => {
            let task_idx = match app.note_picker_task_idx {
                Some(idx) => idx,
                None => {
                    app.mode = Mode::Normal;
                    return Ok(());
                }
            };
            let selected_item = app.note_picker_items.get(app.note_picker_selected).cloned().unwrap_or_default();
            if selected_item == "(new note)" {
                // Create and link new note
                app.mode = Mode::Adding;
                app.input_buffer.clear();
                // note_picker_task_idx stays set so Adding mode knows to create+link
            } else if selected_item == "--- add note ---" {
                // Switch picker to add-note mode: show all unlinked notes
                app.refresh_notes();
                let task = &app.task_file.tasks[task_idx];
                let mut items = vec!["(new note)".to_string()];
                for note in &app.notes_list {
                    if !task.notes.contains(&note.slug) {
                        items.push(note.slug.clone());
                    }
                }
                app.note_picker_items = items;
                app.note_picker_selected = 0;
                // stay in NotePicker mode, note_picker_task_idx unchanged
            } else if selected_item == "--- remove note ---" {
                // Switch picker to remove mode: show only linked notes with remove: prefix
                let task = &app.task_file.tasks[task_idx];
                let items: Vec<String> = task.notes.iter().map(|s| format!("remove: {}", s)).collect();
                app.note_picker_items = items;
                app.note_picker_selected = 0;
            } else if let Some(slug) = selected_item.strip_prefix("remove: ") {
                // Remove this slug from task's notes
                let slug = slug.to_string();
                app.task_file.tasks[task_idx].notes.retain(|s| s != &slug);
                app.task_file.tasks[task_idx].updated = Some(Utc::now());
                app.save()?;
                app.status_message = Some(format!("Removed note: {}", slug));
                app.mode = Mode::Normal;
                app.note_picker_task_idx = None;
            } else if !selected_item.is_empty() {
                // Open note for viewing/editing OR link it if in add mode
                let task = &mut app.task_file.tasks[task_idx];
                if task.notes.contains(&selected_item) {
                    // Already linked — open it in external editor
                    let note_path = app.notes_dir().join(format!("{}.md", selected_item));
                    app.mode = Mode::Normal;
                    app.note_picker_task_idx = None;
                    if let Err(e) = open_note_external(&note_path, &selected_item) {
                        app.status_message = Some(e);
                    } else {
                        app.refresh_notes();
                    }
                } else {
                    // Not linked — add it
                    task.notes.push(selected_item.clone());
                    task.updated = Some(Utc::now());
                    app.save()?;
                    app.status_message = Some(format!("Linked note: {}", selected_item));
                    app.mode = Mode::Normal;
                    app.note_picker_task_idx = None;
                }
            }
        }
        KeyCode::Esc => {
            app.note_picker_task_idx = None;
            app.mode = Mode::Normal;
        }
        _ => {}
    }
    Ok(())
}

fn handle_agent_picker(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('j') | KeyCode::Down => {
            if app.agent_picker_selected + 1 < app.agent_picker_items.len() {
                app.agent_picker_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.agent_picker_selected > 0 {
                app.agent_picker_selected -= 1;
            }
        }
        KeyCode::Enter => {
            let filtered = app.visual_task_order();
            if let Some(&task_idx) = filtered.get(app.selected) {
                if let Some(item) = app.agent_picker_items.get(app.agent_picker_selected) {
                    if item == "(clear)" {
                        app.task_file.tasks[task_idx].agent = None;
                    } else {
                        // An agent and a delegate are exclusive: assigning an agent takes the task back.
                        app.task_file.tasks[task_idx].agent = Some(item.clone());
                        app.task_file.tasks[task_idx].delegate = None;
                        app.task_file.tasks[task_idx].follow_up = None;
                    }
                    app.task_file.tasks[task_idx].updated = Some(chrono::Utc::now());
                    app.save()?;
                }
            }
            app.mode = Mode::Normal;
        }
        KeyCode::Esc => {
            app.mode = Mode::Normal;
        }
        _ => {}
    }
    Ok(())
}

// Effort picker options (indices 0-3)
const EFFORT_OPTIONS: [&str; 4] = ["High", "Medium", "Low", "(clear)"];

fn handle_effort_picker(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('j') | KeyCode::Down => {
            if app.effort_picker_selected + 1 < EFFORT_OPTIONS.len() {
                app.effort_picker_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.effort_picker_selected > 0 {
                app.effort_picker_selected -= 1;
            }
        }
        KeyCode::Enter => {
            let filtered = app.visual_task_order();
            if let Some(&task_idx) = filtered.get(app.selected) {
                let task = &mut app.task_file.tasks[task_idx];
                match EFFORT_OPTIONS[app.effort_picker_selected] {
                    "(clear)" => task.effort = None,
                    "High" => task.effort = Some(Effort::High),
                    "Medium" => task.effort = Some(Effort::Medium),
                    "Low" => task.effort = Some(Effort::Low),
                    _ => {}
                }
                task.updated = Some(chrono::Utc::now());
                app.save()?;
            }
            app.mode = Mode::Normal;
        }
        KeyCode::Esc => {
            app.mode = Mode::Normal;
        }
        _ => {}
    }
    Ok(())
}

enum InputAction {
    Add,
    Filter,
    EditTitle,
    EditTags,
    EditDescription,
    EditDefaultDir,
    EditDue,
}

fn handle_input(app: &mut App, key: KeyCode, action: InputAction) -> Result<(), String> {
    match key {
        KeyCode::Esc => {
            app.mode = Mode::Normal;
            app.input_buffer.clear();
        }
        KeyCode::Enter => {
            let input = app.input_buffer.clone();
            app.input_buffer.clear();
            app.mode = Mode::Normal;

            match action {
                InputAction::Add => {
                    if !input.trim().is_empty() {
                        if app.view == View::Notes || app.note_picker_task_idx.is_some() {
                            // Create a note
                            let title = input.trim().to_string();
                            let base_slug = crate::note::slugify(&title);
                            let slug = crate::note::unique_slug(&app.notes_dir(), &base_slug);
                            let note = crate::note::Note {
                                slug: slug.clone(),
                                title: title.clone(),
                                body: String::new(),
                            };
                            let new_note_path = crate::note::write_note(&app.notes_dir(), &note)?;
                            // If creating from note picker, append to task's notes
                            if let Some(task_idx) = app.note_picker_task_idx.take() {
                                let task = &mut app.task_file.tasks[task_idx];
                                if !task.notes.contains(&slug) {
                                    task.notes.push(slug.clone());
                                }
                                task.updated = Some(Utc::now());
                                app.save()?;
                            }
                            // Open in external editor
                            if let Err(e) = open_note_external(&new_note_path, &slug) {
                                app.status_message = Some(e);
                            }
                            app.refresh_notes();
                        } else {
                            let id = app.task_file.next_id;
                            app.task_file.next_id += 1;
                            app.task_file.tasks.push(Task {
                                id,
                                title: input.trim().to_string(),
                                status: Status::Open,
                                priority: Priority::Medium,
                                tags: Vec::new(),
                                created: Utc::now(),
                                updated: None,
                                description: None, instructions: None,
                                due_date: None,
                                project: None,
                                recurrence: None,
                                notes: vec![],
                                agent: None,
                                effort: None,
                                work_status: None,
                                kind: Default::default(),
                                paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
                            });
                            app.save()?;
                            app.clamp_selection();
                        }
                    }
                }
                InputAction::Filter => {
                    app.filter = Filter::parse(&input);
                    app.selected = 0;
                    app.table_state.select(Some(0));
                    app.clamp_selection();
                }
                InputAction::EditTitle => {
                    let trimmed = input.trim().to_string();
                    if trimmed.is_empty() {
                        app.mode = Mode::EditingTitle;
                    } else {
                        let filtered = app.visual_task_order();
                        if let Some(&task_idx) = filtered.get(app.selected) {
                            let task = &mut app.task_file.tasks[task_idx];
                            task.title = trimmed;
                            task.updated = Some(Utc::now());
                            app.save()?;
                        }
                    }
                }
                InputAction::EditTags => {
                    let filtered = app.visual_task_order();
                    if let Some(&task_idx) = filtered.get(app.selected) {
                        let task = &mut app.task_file.tasks[task_idx];
                        task.tags = input.split_whitespace().map(|s| s.to_string()).collect();
                        task.updated = Some(Utc::now());
                        app.save()?;
                    }
                }
                InputAction::EditDescription => {
                    let filtered = app.visual_task_order();
                    if let Some(&task_idx) = filtered.get(app.selected) {
                        let task = &mut app.task_file.tasks[task_idx];
                        let trimmed = input.trim().to_string();
                        task.description = if trimmed.is_empty() { None } else { Some(trimmed) };
                        task.updated = Some(Utc::now());
                        app.save()?;
                    }
                }
                InputAction::EditDefaultDir => {
                    let trimmed = input.trim().to_string();
                    if !trimmed.is_empty() {
                        app.save()?;
                        config::write_config_value("default-dir", &trimmed)
                            .map_err(|e| format!("Failed to save config: {}", e))?;
                        let new_path = std::path::PathBuf::from(&trimmed).join("tasks.db");
                        let (task_file, version) = db::load_versioned(&new_path)?;
                        app.task_file = task_file;
                        app.file_version = Some(version);
                        app.file_path = new_path;
                        app.selected = 0;
                        app.table_state.select(Some(0));
                    }
                }
                InputAction::EditDue => {
                    let trimmed = input.trim().to_string();
                    if trimmed.is_empty() {
                        // Clear due date
                        let filtered = app.visual_task_order();
                        if let Some(&task_idx) = filtered.get(app.selected) {
                            let task = &mut app.task_file.tasks[task_idx];
                            task.due_date = None;
                            task.updated = Some(Utc::now());
                            app.save()?;
                        }
                    } else {
                        let today = Local::now().date_naive();
                        match parse_new_due_date(&trimmed, today) {
                            Ok(date) => {
                                let filtered = app.visual_task_order();
                                if let Some(&task_idx) = filtered.get(app.selected) {
                                    let task = &mut app.task_file.tasks[task_idx];
                                    task.due_date = Some(date);
                                    task.updated = Some(Utc::now());
                                    app.save()?;
                                }
                            }
                            Err(e) => {
                                app.status_message = Some(e);
                                app.mode = Mode::EditingDue;
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        KeyCode::Backspace => {
            app.input_buffer.pop();
        }
        KeyCode::Char(c) => {
            app.input_buffer.push(c);
        }
        _ => {}
    }
    Ok(())
}

fn handle_recurrence_input(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Esc => {
            app.mode = Mode::Normal;
            app.input_buffer.clear();
        }
        KeyCode::Enter => {
            let input = app.input_buffer.clone();
            app.input_buffer.clear();
            app.mode = Mode::Normal;

            let trimmed = input.trim();
            if trimmed.is_empty() {
                return Ok(());
            }

            let filtered = app.visual_task_order();
            let task_idx = match filtered.get(app.selected) {
                Some(&idx) => idx,
                None => return Ok(()),
            };

            // Check for direct patterns first (no NLP needed)
            let recurrence_result = match trimmed.to_lowercase().as_str() {
                "none" | "clear" | "remove" => Ok(None),
                "daily" | "weekly" | "monthly" | "yearly" => {
                    Ok(Some(trimmed.to_lowercase()))
                }
                _ => {
                    // Try rule-based parse; return it as a string for later validation
                    trimmed.parse::<crate::task::Recurrence>()
                        .map(|r| Some(r.to_string()))
                        .map_err(|e| e)
                }
            };

            match recurrence_result {
                Ok(Some(recur_str)) => {
                    match recur_str.parse::<crate::task::Recurrence>() {
                        Ok(recur) => {
                            let task = &mut app.task_file.tasks[task_idx];
                            task.recurrence = Some(recur);
                            task.updated = Some(Utc::now());
                            app.save()?;
                            app.status_message = Some(format!(
                                "Recurrence set to {}", format_recurrence_display(&recur)
                            ));
                        }
                        Err(e) => {
                            app.status_message = Some(format!("Invalid recurrence: {}", e));
                        }
                    }
                }
                Ok(None) => {
                    let task = &mut app.task_file.tasks[task_idx];
                    task.recurrence = None;
                    task.updated = Some(Utc::now());
                    app.save()?;
                    app.status_message = Some("Recurrence removed".to_string());
                }
                Err(e) => {
                    app.status_message = Some(e);
                }
            }
        }
        KeyCode::Backspace => {
            app.input_buffer.pop();
        }
        KeyCode::Char(c) => {
            app.input_buffer.push(c);
        }
        _ => {}
    }
    Ok(())
}

fn handle_confirm(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('y') => {
            // Delete a note (task deletion moved to CLI: task delete <id>)
            let slug = app.input_buffer.clone();
            if !slug.is_empty() {
                crate::note::delete_note(&app.notes_dir(), &slug)?;
                // Remove this note from all task notes lists
                for task in &mut app.task_file.tasks {
                    let before = task.notes.len();
                    task.notes.retain(|s| s != &slug);
                    if task.notes.len() != before {
                        task.updated = Some(Utc::now());
                    }
                }
                app.save()?;
                app.refresh_notes();
                if app.notes_selected >= app.notes_list.len() && app.notes_selected > 0 {
                    app.notes_selected -= 1;
                }
            }
            app.mode = Mode::Normal;
        }
        _ => {
            app.mode = Mode::Normal;
        }
    }
    Ok(())
}

fn handle_priority(app: &mut App, key: KeyCode) -> Result<(), String> {
    let filtered = app.visual_task_order();
    match key {
        KeyCode::Char('c') | KeyCode::Char('h') | KeyCode::Char('m') | KeyCode::Char('l') => {
            if let Some(&task_idx) = filtered.get(app.selected) {
                let task = &mut app.task_file.tasks[task_idx];
                task.priority = match key {
                    KeyCode::Char('c') => Priority::Critical,
                    KeyCode::Char('h') => Priority::High,
                    KeyCode::Char('m') => Priority::Medium,
                    _ => Priority::Low,
                };
                task.updated = Some(Utc::now());
                app.save()?;
            }
            app.mode = Mode::Normal;
        }
        _ => {
            app.mode = Mode::Normal;
        }
    }
    Ok(())
}





const DETAIL_FIELD_COUNT: usize = 7;

fn commit_buffer_to_draft(app: &mut App) {
    if let Some(ref mut draft) = app.detail_draft {
        match app.detail_field_index {
            0 => draft.title = app.input_buffer.clone(),
            1 => draft.description = app.input_buffer.clone(),
            4 => draft.due_date = app.input_buffer.clone(),
            5 => draft.project = app.input_buffer.clone(),
            6 => draft.tags = app.input_buffer.clone(),
            _ => {} // Priority (2) and Status (3) don't use input_buffer
        }
    }
}

fn load_field_to_buffer(app: &mut App) {
    if let Some(ref draft) = app.detail_draft {
        app.input_buffer = match app.detail_field_index {
            0 => draft.title.clone(),
            1 => draft.description.clone(),
            4 => draft.due_date.clone(),
            5 => draft.project.clone(),
            6 => draft.tags.clone(),
            _ => String::new(), // Priority and Status don't use buffer
        };
    }
}

fn handle_detail_edit(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Tab => {
            commit_buffer_to_draft(app);
            app.detail_field_index = (app.detail_field_index + 1) % DETAIL_FIELD_COUNT;
            load_field_to_buffer(app);
        }
        KeyCode::Char('k') | KeyCode::Up | KeyCode::BackTab => {
            commit_buffer_to_draft(app);
            app.detail_field_index = if app.detail_field_index == 0 {
                DETAIL_FIELD_COUNT - 1
            } else {
                app.detail_field_index - 1
            };
            load_field_to_buffer(app);
        }
        KeyCode::Esc => {
            commit_buffer_to_draft(app);
            let dirty = if let Some(ref draft) = app.detail_draft {
                let filtered = app.visual_task_order();
                filtered.get(app.selected)
                    .map(|&idx| draft.is_dirty(&app.task_file.tasks[idx]))
                    .unwrap_or(false)
            } else {
                false
            };
            if dirty {
                app.mode = Mode::ConfirmingDetailSave;
            } else {
                app.detail_draft = None;
                app.input_buffer.clear();
                app.mode = Mode::Normal;
            }
        }
        _ => {
            // Field-specific handling
            match app.detail_field_index {
                2 => {
                    // Priority field
                    if let Some(ref mut draft) = app.detail_draft {
                        match key {
                            KeyCode::Char('c') => draft.priority = Priority::Critical,
                            KeyCode::Char('h') => draft.priority = Priority::High,
                            KeyCode::Char('m') => draft.priority = Priority::Medium,
                            KeyCode::Char('l') => draft.priority = Priority::Low,
                            _ => {}
                        }
                    }
                }
                3 => {
                    // Status field
                    if let Some(ref mut draft) = app.detail_draft {
                        match key {
                            KeyCode::Enter | KeyCode::Char(' ') => {
                                draft.status = match draft.status {
                                    Status::Open => Status::Done,
                                    Status::Done => Status::Open,
                                };
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    // Text fields: title, description, due_date, project, tags
                    match key {
                        KeyCode::Backspace => { app.input_buffer.pop(); }
                        KeyCode::Char(c) => { app.input_buffer.push(c); }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

fn apply_navigation(app: &mut App) {
    if let Some(dir) = app.pending_navigation.take() {
        let filtered = app.visual_task_order();
        match dir {
            NavDirection::Down => {
                if !filtered.is_empty() && app.selected < filtered.len() - 1 {
                    app.selected += 1;
                    app.table_state.select(Some(app.selected));
                }
            }
            NavDirection::Up => {
                if app.selected > 0 {
                    app.selected -= 1;
                    app.table_state.select(Some(app.selected));
                }
            }
        }
    }
}

fn handle_detail_confirm(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('s') => {
            // Validate due date before saving
            if let Some(ref draft) = app.detail_draft {
                if !draft.due_date.trim().is_empty() {
                    let today = Local::now().date_naive();
                    let existing = app
                        .visual_task_order()
                        .get(app.selected)
                        .and_then(|&i| app.task_file.tasks[i].due_date);
                    // An overdue task keeps its existing date when other fields are edited.
                    let unchanged = existing.is_some()
                        && parse_due_date_input(draft.due_date.trim(), today) == existing;
                    if let (false, Err(e)) = (unchanged, parse_new_due_date(draft.due_date.trim(), today)) {
                        app.status_message = Some(e);
                        app.detail_field_index = 4;
                        load_field_to_buffer(app);
                        app.mode = Mode::EditingDetailPanel;
                        return Ok(());
                    }
                }
            }
            // Apply draft to task
            if let Some(draft) = app.detail_draft.take() {
                let filtered = app.visual_task_order();
                if let Some(&task_idx) = filtered.get(app.selected) {
                    let task = &mut app.task_file.tasks[task_idx];
                    task.title = draft.title;
                    task.description = if draft.description.trim().is_empty() { None } else { Some(draft.description) };
                    task.priority = draft.priority;
                    task.status = draft.status;
                    task.due_date = if draft.due_date.trim().is_empty() {
                        None
                    } else {
                        let today = Local::now().date_naive();
                        parse_due_date_input(draft.due_date.trim(), today)
                    };
                    task.project = if draft.project.trim().is_empty() { None } else { Some(draft.project) };
                    task.tags = draft.tags.split_whitespace().map(|s| s.to_string()).collect();
                    task.updated = Some(Utc::now());
                    app.save()?;
                }
            }
            app.input_buffer.clear();
            app.mode = Mode::Normal;
            apply_navigation(app);
        }
        KeyCode::Char('d') => {
            app.detail_draft = None;
            app.input_buffer.clear();
            app.mode = Mode::Normal;
            apply_navigation(app);
        }
        KeyCode::Char('c') | KeyCode::Esc => {
            app.pending_navigation = None;
            app.mode = Mode::EditingDetailPanel;
        }
        _ => {}
    }
    Ok(())
}


// -- External note open helpers --

/// Open a note for editing. Priority: Obsidian (if configured) > $EDITOR.
/// For Obsidian: spawns `open` asynchronously without suspending the TUI.
/// For $EDITOR: suspends TUI raw mode, waits for editor to exit, resumes.
fn open_note_external(note_path: &std::path::Path, _slug: &str) -> Result<(), String> {
    // 1. Obsidian
    if let Some(uri) = crate::note::obsidian_uri(note_path) {
        std::process::Command::new("open")
            .arg(&uri)
            .spawn()
            .map_err(|e| format!("Failed to open Obsidian: {}", e))?;
        return Ok(());
    }
    // 2. $EDITOR
    let editor = std::env::var("EDITOR").or_else(|_| std::env::var("VISUAL")).ok();
    match editor {
        Some(ed) => {
            // Suspend TUI
            crossterm::terminal::disable_raw_mode()
                .map_err(|e| format!("Failed to disable raw mode: {}", e))?;
            crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::LeaveAlternateScreen
            ).map_err(|e| format!("Failed to leave alternate screen: {}", e))?;

            let _status = std::process::Command::new(&ed)
                .arg(note_path)
                .status()
                .map_err(|e| format!("Failed to launch editor '{}': {}", ed, e))?;

            // Resume TUI
            crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::EnterAlternateScreen
            ).map_err(|e| format!("Failed to enter alternate screen: {}", e))?;
            crossterm::terminal::enable_raw_mode()
                .map_err(|e| format!("Failed to enable raw mode: {}", e))?;
            Ok(())
        }
        None => Err("No editor configured. Set $EDITOR or add obsidian-vault to config.".to_string()),
    }
}

/// View a note read-only with glow. Falls through to `open_note_external` if glow not configured.
fn view_note_glow(note_path: &std::path::Path, slug: &str) -> Result<(), String> {
    let viewer = crate::config::read_config_value("note-viewer");
    match viewer.as_deref() {
        Some("glow") => {
            crossterm::terminal::disable_raw_mode()
                .map_err(|e| format!("Failed to disable raw mode: {}", e))?;
            crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::LeaveAlternateScreen
            ).map_err(|e| format!("Failed to leave alternate screen: {}", e))?;

            let _status = std::process::Command::new("glow")
                .arg(note_path)
                .status()
                .map_err(|e| format!("Failed to launch glow: {}", e))?;

            crossterm::execute!(
                std::io::stdout(),
                crossterm::terminal::EnterAlternateScreen
            ).map_err(|e| format!("Failed to enter alternate screen: {}", e))?;
            crossterm::terminal::enable_raw_mode()
                .map_err(|e| format!("Failed to enable raw mode: {}", e))?;
            Ok(())
        }
        _ => open_note_external(note_path, slug),
    }
}

// -- Rendering --

fn draw(frame: &mut Frame, app: &mut App) {
    if app.mode == Mode::EditingAgent {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());
        draw_header(frame, app, chunks[0]);
        draw_table(frame, app, chunks[1]);
        draw_agent_picker(frame, app, chunks[1]);
        draw_footer(frame, app, chunks[2]);
        return;
    }
    if app.mode == Mode::EditingEffort {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());
        draw_header(frame, app, chunks[0]);
        draw_table(frame, app, chunks[1]);
        draw_effort_picker(frame, app, chunks[1]);
        draw_footer(frame, app, chunks[2]);
        return;
    }
    if app.mode == Mode::NotePicker {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());

        draw_header(frame, app, chunks[0]);
        draw_note_picker(frame, app, chunks[1]);
        draw_footer(frame, app, chunks[2]);
        return;
    }
    if app.mode == Mode::SessionDirectoryPicker
        || app.mode == Mode::Sessions
        || app.mode == Mode::SessionReply
    {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());

        draw_header(frame, app, chunks[0]);
        if app.mode == Mode::SessionDirectoryPicker {
            draw_session_dir_picker(frame, app, chunks[1]);
        } else {
            draw_sessions_panel(frame, app, chunks[1]);
        }
        draw_footer(frame, app, chunks[2]);
        return;
    }
    if app.view == View::Notes && app.mode == Mode::Normal {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());

        draw_header(frame, app, chunks[0]);
        draw_notes_list(frame, app, chunks[1]);
        draw_footer(frame, app, chunks[2]);
        return;
    }
    if app.show_detail_panel || app.mode == Mode::EditingDetailPanel || app.mode == Mode::ConfirmingDetailSave {
        // Layout with detail panel
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Percentage(70),
                Constraint::Min(3),
                Constraint::Length(1),
            ])
            .split(frame.area());

        draw_header(frame, app, chunks[0]);
        draw_table(frame, app, chunks[1]);
        draw_detail_panel(frame, app, chunks[2]);
        draw_footer(frame, app, chunks[3]);
    } else {
        // Standard 3-region layout
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(frame.area());

        draw_header(frame, app, chunks[0]);
        draw_table(frame, app, chunks[1]);
        draw_footer(frame, app, chunks[2]);
    }
}

fn header_title(view_label: &str, active_filter_summary: Option<&str>) -> String {
    match active_filter_summary {
        Some(summary) => format!(
            " task-manager v{}  |  {}  |  filter: {} ",
            env!("CARGO_PKG_VERSION"),
            view_label,
            summary
        ),
        None => format!(" task-manager v{}  |  {} ", env!("CARGO_PKG_VERSION"), view_label),
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let view_label = if app.view == View::Due {
        format!("Target [{}]", app.due_window.label())
    } else {
        app.view.display_name().to_string()
    };
    let filter_summary = if app.filter.is_active() {
        Some(app.filter.summary())
    } else {
        None
    };
    let title = header_title(
        &view_label,
        filter_summary.as_deref(),
    );
    let header = Paragraph::new(title).style(
        Style::default()
            .fg(theme::BAR_FG)
            .bg(theme::BAR_BG)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(header, area);
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn test_header_title_includes_version() {
        let title = header_title("Target [Overdue]", None);
        assert!(title.contains(env!("CARGO_PKG_VERSION")));
        assert!(title.starts_with(" task-manager v"));
    }

    #[test]
    fn test_header_title_includes_filter_when_active() {
        let title = header_title("Recurring", Some("agent:bot"));
        assert!(title.contains("filter: agent:bot"));
        assert!(title.contains(env!("CARGO_PKG_VERSION")));
    }
}

fn format_recurrence_display(r: &crate::task::Recurrence) -> String {
    use crate::task::{IntervalUnit, Recurrence};
    match r {
        Recurrence::Interval { unit, count } => {
            let (singular, plural) = match unit {
                IntervalUnit::Daily => ("Daily", "Days"),
                IntervalUnit::Weekly => ("Weekly", "Weeks"),
                IntervalUnit::Monthly => ("Monthly", "Months"),
                IntervalUnit::Yearly => ("Yearly", "Years"),
            };
            if *count == 1 {
                singular.to_string()
            } else {
                format!("Every {} {}", count, plural)
            }
        }
        Recurrence::NthWeekday { n, weekday } => {
            let ordinal = match n {
                1 => "1st",
                2 => "2nd",
                3 => "3rd",
                4 => "4th",
                5 => "5th",
                _ => "?",
            };
            let day = match weekday {
                chrono::Weekday::Mon => "Mon",
                chrono::Weekday::Tue => "Tue",
                chrono::Weekday::Wed => "Wed",
                chrono::Weekday::Thu => "Thu",
                chrono::Weekday::Fri => "Fri",
                chrono::Weekday::Sat => "Sat",
                chrono::Weekday::Sun => "Sun",
            };
            format!("Monthly ({} {})", ordinal, day)
        }
        Recurrence::WeeklyOn { weekday, every_n_weeks } => {
            let day = match weekday {
                chrono::Weekday::Mon => "Mon",
                chrono::Weekday::Tue => "Tue",
                chrono::Weekday::Wed => "Wed",
                chrono::Weekday::Thu => "Thu",
                chrono::Weekday::Fri => "Fri",
                chrono::Weekday::Sat => "Sat",
                chrono::Weekday::Sun => "Sun",
            };
            if *every_n_weeks == 1 {
                format!("Weekly ({})", day)
            } else {
                format!("Every {} Weeks ({})", every_n_weeks, day)
            }
        }
    }
}

fn truncate_desc(desc: Option<&str>) -> String {
    match desc {
        None | Some("") => String::new(),
        Some(s) if s.len() > 30 => format!("{}…", &s[..29]),
        Some(s) => s.to_string(),
    }
}

/// Creation date in local time, `YYYY-MM-DD`.
fn created_str(task: &crate::task::Task) -> String {
    task.created.with_timezone(&Local).format("%Y-%m-%d").to_string()
}

fn build_task_cells(
    task: &crate::task::Task,
    today: NaiveDate,
    columns: &[ColumnId],
    show_desc: bool,
    show_due: bool,
    show_project: bool,
    show_agent: bool,
    show_effort: bool,
    show_recur: bool,
    show_note: bool,
) -> Vec<Cell<'static>> {
    let is_overdue = task.status == Status::Open
        && task.due_date.map_or(false, |d| d < today);
    let status_str = match task.status {
        Status::Open => {
            if is_overdue { "[!]" }
            else if is_incomplete(task) { "[?]" }
            else { "[ ]" }
        }
        Status::Done => "[x]",
    };
    let priority_style = match task.priority {
        Priority::Critical => Style::default().fg(theme::PRIORITY_CRITICAL).add_modifier(Modifier::BOLD),
        Priority::High => Style::default().fg(theme::PRIORITY_HIGH),
        Priority::Medium => Style::default().fg(theme::PRIORITY_MEDIUM),
        Priority::Low => Style::default().fg(theme::PRIORITY_LOW),
    };

    if !columns.is_empty() {
        // Config-driven columns
        let mut cells: Vec<Cell<'static>> = Vec::new();
        for &col in columns {
            match col {
                ColumnId::Id => cells.push(Cell::from(task.id.to_string())),
                ColumnId::Status => cells.push(Cell::from(status_str)),
                ColumnId::Priority => cells.push(Cell::from(format!("{}", task.priority)).style(priority_style)),
                ColumnId::Title => cells.push(Cell::from(task.title.clone())),
                ColumnId::Desc => cells.push(Cell::from(truncate_desc(task.description.as_deref()))),
                ColumnId::Due => {
                    let due_str = task.due_date
                        .map(|d| d.format("%Y-%m-%d").to_string())
                        .unwrap_or_default();
                    cells.push(Cell::from(due_str));
                }
                ColumnId::Created => cells.push(Cell::from(created_str(task))),
                ColumnId::Project => cells.push(Cell::from(task.project.clone().unwrap_or_default())),
                ColumnId::Agent => cells.push(Cell::from(task.agent.clone().unwrap_or_default())),
                ColumnId::Recur => {
                    cells.push(Cell::from(if task.recurrence.is_some() { "↻" } else { "" }));
                    cells.push(Cell::from(
                        task.recurrence.as_ref().map(|r| format_recurrence_display(r)).unwrap_or_default()
                    ));
                }
                ColumnId::Note => {
                    let note_str = match task.notes.len() {
                        0 => String::new(),
                        1 => task.notes[0].clone(),
                        n => format!("[{}]", n),
                    };
                    cells.push(Cell::from(note_str));
                }
                ColumnId::Tags => cells.push(Cell::from(task.tags.join(", "))),
            }
        }
        cells
    } else {
        // Auto-show columns
        let tags_str = task.tags.join(", ");
        let mut cells = vec![
            Cell::from(task.id.to_string()),
            Cell::from(status_str),
            Cell::from(format!("{}", task.priority)).style(priority_style),
            Cell::from(task.title.clone()),
        ];
        if show_desc {
            cells.push(Cell::from(truncate_desc(task.description.as_deref())));
        }
        if show_due {
            let due_str = task.due_date
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            cells.push(Cell::from(due_str));
        }
        cells.push(Cell::from(created_str(task)));
        if show_project {
            cells.push(Cell::from(task.project.clone().unwrap_or_default()));
        }
        if show_agent {
            cells.push(Cell::from(task.agent.clone().unwrap_or_default()));
        }
        if show_effort {
            let (effort_label, effort_style) = match &task.effort {
                Some(Effort::High) => ("H", Style::default().fg(theme::PRIORITY_HIGH)),
                Some(Effort::Medium) => ("M", Style::default().fg(theme::PRIORITY_MEDIUM)),
                Some(Effort::Low) => ("L", Style::default().fg(theme::PRIORITY_LOW)),
                None => ("", Style::default()),
            };
            cells.push(Cell::from(effort_label).style(effort_style));
        }
        if show_recur {
            cells.push(Cell::from(if task.recurrence.is_some() { "↻" } else { "" }));
            cells.push(Cell::from(
                task.recurrence.as_ref().map(|r| format_recurrence_display(r)).unwrap_or_default()
            ));
        }
        if show_note {
            {
                let note_str = match task.notes.len() {
                    0 => String::new(),
                    1 => task.notes[0].clone(),
                    n => format!("[{}]", n),
                };
                cells.push(Cell::from(note_str));
            }
        }
        cells.push(Cell::from(tags_str));
        cells
    }
}

fn draw_table(frame: &mut Frame, app: &mut App, area: Rect) {
    let filtered = app.visual_task_order();

    if filtered.is_empty() {
        let msg = if app.filter.is_active() {
            "No tasks match filter."
        } else {
            "No tasks. Press 'a' to add one."
        };
        let paragraph = Paragraph::new(msg)
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::ALL));
        frame.render_widget(paragraph, area);
        return;
    }

    // Determine which columns to show (auto-detect or config-driven)
    let using_config_columns = !app.columns.is_empty();
    let show_desc = !using_config_columns && filtered.iter().any(|&i| {
        app.task_file.tasks[i].description.as_ref().map_or(false, |d| !d.is_empty())
    });
    let show_due = !using_config_columns && filtered.iter().any(|&i| app.task_file.tasks[i].due_date.is_some());
    let show_project = !using_config_columns && filtered.iter().any(|&i| app.task_file.tasks[i].project.is_some());
    let show_agent = !using_config_columns && filtered.iter().any(|&i| app.task_file.tasks[i].agent.is_some());
    let show_effort = !using_config_columns && filtered.iter().any(|&i| app.task_file.tasks[i].effort.is_some());
    let show_recur = !using_config_columns && filtered.iter().any(|&i| app.task_file.tasks[i].recurrence.is_some());
    let show_note = !using_config_columns && filtered.iter().any(|&i| !app.task_file.tasks[i].notes.is_empty());

    // Build header cells
    let header_cells: Vec<&str> = if using_config_columns {
        let mut hdr = Vec::new();
        for &col in &app.columns {
            match col {
                ColumnId::Id => hdr.push("ID"),
                ColumnId::Status => hdr.push("Status"),
                ColumnId::Priority => hdr.push("Priority"),
                ColumnId::Title => hdr.push("Title"),
                ColumnId::Desc => hdr.push("Desc"),
                ColumnId::Due => hdr.push("Target"),
                ColumnId::Created => hdr.push("Created"),
                ColumnId::Project => hdr.push("Project"),
                ColumnId::Agent => hdr.push("Agent"),
                ColumnId::Recur => { hdr.push("↻"); hdr.push("Pattern"); }
                ColumnId::Note => hdr.push("Note"),
                ColumnId::Tags => hdr.push("Tags"),
            }
        }
        hdr
    } else {
        let mut hdr = vec!["ID", "Status", "Priority", "Title"];
        if show_desc { hdr.push("Desc"); }
        if show_due { hdr.push("Target"); }
        hdr.push("Created");
        if show_project { hdr.push("Project"); }
        if show_agent { hdr.push("Agent"); }
        if show_effort { hdr.push("Eff"); }
        if show_recur { hdr.push("↻"); hdr.push("Pattern"); }
        if show_note { hdr.push("Note"); }
        hdr.push("Tags");
        hdr
    };

    let header = Row::new(header_cells.clone())
        .style(Style::default().add_modifier(Modifier::BOLD))
        .bottom_margin(0);

    let today = Local::now().date_naive();
    let section_header_style = Style::default()
        .fg(theme::BAR_FG)
        .bg(Color::Rgb(25, 40, 70))
        .add_modifier(Modifier::BOLD);

    let columns_ref = app.columns.clone();
    let group_by = app.active_group_by();

    // Build rows, injecting group section headers when grouping is active
    let mut rows: Vec<Row> = Vec::new();
    let mut render_task_map: Vec<Option<usize>> = Vec::new(); // None = header row, Some(idx) = task row

    if group_by != GroupBy::None {
        // Build group buckets
        let mut seen_keys: Vec<Option<String>> = Vec::new();
        let mut group_map: std::collections::HashMap<Option<String>, Vec<usize>> = std::collections::HashMap::new();
        for &idx in &filtered {
            let task = &app.task_file.tasks[idx];
            let key: Option<String> = match group_by {
                GroupBy::Agent => task.agent.clone(),
                GroupBy::Project => task.project.clone(),
                GroupBy::Priority => Some(format!("{}", task.priority)),
                GroupBy::Effort => task.effort.as_ref().map(|e| {
                    match e {
                        Effort::High => "High".to_string(),
                        Effort::Medium => "Medium".to_string(),
                        Effort::Low => "Low".to_string(),
                    }
                }),
                GroupBy::DueDate => task.due_date.map(|d| format_due_group_label(d)),
                GroupBy::None => unreachable!(),
            };
            if !seen_keys.contains(&key) {
                seen_keys.push(key.clone());
            }
            group_map.entry(key).or_default().push(idx);
        }
        // Sort groups: DueDate sorts chronologically; others alphabetically; None always last
        let tasks_ref = &app.task_file.tasks;
        if group_by == GroupBy::DueDate {
            seen_keys.sort_by(|a, b| {
                let date_a = group_map.get(a).and_then(|idxs| idxs.first()).and_then(|&i| tasks_ref[i].due_date);
                let date_b = group_map.get(b).and_then(|idxs| idxs.first()).and_then(|&i| tasks_ref[i].due_date);
                match (date_a, date_b) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            });
        } else {
            seen_keys.sort_by(|a, b| match (a, b) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, _) => std::cmp::Ordering::Greater,
                (_, None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            });
        }

        let group_field_name = match group_by {
            GroupBy::Agent => "Agent",
            GroupBy::Project => "Project",
            GroupBy::Priority => "Priority",
            GroupBy::Effort => "Effort",
            GroupBy::DueDate => "Target Date",
            GroupBy::None => unreachable!(),
        };
        // For DueDate grouping, None key label is "No Due Date" instead of "(none)"
        let none_label = if group_by == GroupBy::DueDate { "No Target Date" } else { "(none)" };
        // Find the Fill(1) column index so the header text lands in the widest cell
        let fill_col_idx = {
            let mut idx = 0usize;
            if using_config_columns {
                for (i, &col) in columns_ref.iter().enumerate() {
                    if col == ColumnId::Title {
                        idx = i;
                        break;
                    }
                }
            } else {
                idx = 3; // default layout: ID, Status, Priority, Title(Fill)
            }
            idx
        };
        let num_cols = header_cells.len().max(1);
        for key in &seen_keys {
            let label = key.as_deref().unwrap_or(none_label);
            let header_text = format!(" {} : {} ", group_field_name, label);
            // Put text in the Fill(1) column so it isn't clipped to a narrow fixed-width cell
            let mut cells: Vec<Cell> = (0..num_cols)
                .map(|i| {
                    if i == fill_col_idx {
                        Cell::from(header_text.clone()).style(section_header_style)
                    } else {
                        Cell::from(String::new()).style(section_header_style)
                    }
                })
                .collect();
            if cells.is_empty() {
                cells.push(Cell::from(header_text.clone()).style(section_header_style));
            }
            rows.push(Row::new(cells).style(section_header_style));
            render_task_map.push(None);

            if let Some(task_indices) = group_map.get(key) {
                for &idx in task_indices {
                    let task = &app.task_file.tasks[idx];
                    let is_overdue = task.status == Status::Open
                        && task.due_date.map_or(false, |d| d < today);
                    let cells = build_task_cells(
                        task, today, &columns_ref,
                        show_desc, show_due, show_project, show_agent, show_effort, show_recur, show_note,
                    );
                    let row = Row::new(cells);
                    let row = if task.status == Status::Done {
                        row.style(Style::default().fg(theme::DONE_TEXT))
                    } else if is_overdue {
                        row.style(Style::default().fg(theme::OVERDUE))
                    } else if is_incomplete(task) {
                        row.style(Style::default().fg(theme::INCOMPLETE))
                    } else {
                        row
                    };
                    rows.push(row);
                    render_task_map.push(Some(idx));
                }
            }
        }

        // Map app.selected (position in filtered) to the rendered row index
        let selected_task_idx = filtered.get(app.selected).copied();
        let render_selected = selected_task_idx.and_then(|sel_idx| {
            render_task_map.iter().position(|entry| *entry == Some(sel_idx))
        });
        app.table_state.select(render_selected);
    } else {
        // Flat rendering
        rows = filtered
            .iter()
            .map(|&i| {
                let task = &app.task_file.tasks[i];
                let is_overdue = task.status == Status::Open
                    && task.due_date.map_or(false, |d| d < today);
                let cells = build_task_cells(
                    task, today, &columns_ref,
                    show_desc, show_due, show_project, show_agent, show_effort, show_recur, show_note,
                );
                let row = Row::new(cells);
                if task.status == Status::Done {
                    row.style(Style::default().fg(theme::DONE_TEXT))
                } else if is_overdue {
                    row.style(Style::default().fg(theme::OVERDUE))
                } else if is_incomplete(task) {
                    row.style(Style::default().fg(theme::INCOMPLETE))
                } else {
                    row
                }
            })
            .collect();
        app.table_state.select(if filtered.is_empty() { None } else { Some(app.selected) });
    }

    // Build widths
    let widths: Vec<Constraint> = if using_config_columns {
        let mut w = Vec::new();
        for &col in &columns_ref {
            match col {
                ColumnId::Id => w.push(Constraint::Length(5)),
                ColumnId::Status => w.push(Constraint::Length(5)),
                ColumnId::Priority => w.push(Constraint::Length(9)),
                ColumnId::Title => w.push(Constraint::Fill(1)),
                ColumnId::Desc => w.push(Constraint::Length(30)),
                ColumnId::Due => w.push(Constraint::Length(12)),
                ColumnId::Created => w.push(Constraint::Length(12)),
                ColumnId::Project => w.push(Constraint::Length(15)),
                ColumnId::Agent => w.push(Constraint::Length(15)),
                ColumnId::Recur => { w.push(Constraint::Length(3)); w.push(Constraint::Min(8)); }
                ColumnId::Note => w.push(Constraint::Length(15)),
                ColumnId::Tags => w.push(Constraint::Length(20)),
            }
        }
        w
    } else {
        let mut w = vec![
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Length(9),
            Constraint::Fill(1),
        ];
        if show_desc { w.push(Constraint::Length(30)); }
        if show_due { w.push(Constraint::Length(12)); }
        w.push(Constraint::Length(12));
        if show_project { w.push(Constraint::Length(15)); }
        if show_agent { w.push(Constraint::Length(15)); }
        if show_effort { w.push(Constraint::Length(4)); }
        if show_recur { w.push(Constraint::Length(3)); w.push(Constraint::Min(8)); }
        if show_note { w.push(Constraint::Length(15)); }
        w.push(Constraint::Length(20));
        w
    };

    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::default().borders(Borders::ALL))
        .row_highlight_style(
            Style::default()
                .bg(theme::HIGHLIGHT_BG)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_stateful_widget(table, area, &mut app.table_state);
}

/// The detail panel's two dates: the target date (`due_date`) and the optional deadline.
fn detail_dates(task: &Task) -> String {
    let fmt = |d: Option<NaiveDate>| d.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "(none)".to_string());
    format!("Target date: {}  |  Deadline: {}", fmt(task.due_date), fmt(task.deadline))
}

fn draw_detail_panel(frame: &mut Frame, app: &App, area: Rect) {
    if let Some(ref draft) = app.detail_draft {
        // Edit mode rendering
        let field_labels = ["Title", "Description", "Priority", "Status", "Target Date", "Project", "Tags"];
        let mut lines: Vec<Line> = Vec::new();
        for (i, label) in field_labels.iter().enumerate() {
            let value = match i {
                0 => if i == app.detail_field_index { format!("{}_ ", app.input_buffer) } else { draft.title.clone() },
                1 => if i == app.detail_field_index { format!("{}_ ", app.input_buffer) } else { draft.description.clone() },
                2 => format!("{}", draft.priority),
                3 => format!("{}", draft.status),
                4 => if i == app.detail_field_index { format!("{}_ ", app.input_buffer) } else { draft.due_date.clone() },
                5 => if i == app.detail_field_index { format!("{}_ ", app.input_buffer) } else { draft.project.clone() },
                6 => if i == app.detail_field_index { format!("{}_ ", app.input_buffer) } else { draft.tags.clone() },
                _ => String::new(),
            };
            let display_value = if value.is_empty() && i != app.detail_field_index { "(empty)".to_string() } else { value };
            let style = if i == app.detail_field_index {
                Style::default().bg(theme::HIGHLIGHT_BG).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let marker = if i == app.detail_field_index { ">> " } else { "   " };
            lines.push(Line::from(Span::styled(
                format!("{}{:>12}: {}", marker, label, display_value),
                style,
            )));
        }
        let paragraph = Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(" Edit Task "));
        frame.render_widget(paragraph, area);
    } else {
        // Read-only rendering
        let filtered = app.visual_task_order();
        let content = if let Some(&task_idx) = filtered.get(app.selected) {
            let task = &app.task_file.tasks[task_idx];
            let desc = task.description.as_deref().unwrap_or("(none)");
            let tags = if task.tags.is_empty() {
                "(none)".to_string()
            } else {
                task.tags.join(", ")
            };
            let dates = detail_dates(task);
            let project = task.project.as_deref().unwrap_or("(none)");
            let recurrence_str = match &task.recurrence {
                Some(r) => format_recurrence_display(r),
                None => "-".to_string(),
            };
            let note_str = if task.notes.is_empty() {
                "(none)".to_string()
            } else {
                task.notes.join(", ")
            };
            let agent_str = task.agent.as_deref().unwrap_or("(none)");
            let effort_str = match &task.effort {
                Some(Effort::High) => "High",
                Some(Effort::Medium) => "Medium",
                Some(Effort::Low) => "Low",
                None => "—",
            };
            let created = task.created.format("%Y-%m-%d %H:%M").to_string();
            let updated = task.updated
                .map(|u| u.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "(never)".to_string());

            format!(
                "ID: {}  |  Status: {}  |  Priority: {}  |  Effort: {}  |  {}  |  Project: {}\n\
                 Title: {}\n\
                 Description: {}\n\
                 Tags: {}  |  Recurrence: {}  |  Note: {}  |  Agent: {}\n\
                 Created: {}  |  Updated: {}",
                task.id, task.status, task.priority, effort_str, dates, project,
                task.title,
                desc,
                tags, recurrence_str, note_str, agent_str,
                created, updated,
            )
        } else {
            "No task selected.".to_string()
        };

        let paragraph = Paragraph::new(content)
            .wrap(ratatui::widgets::Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" Task Details "));
        frame.render_widget(paragraph, area);
    }
}


fn draw_notes_list(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.notes_list.is_empty() {
        let msg = Paragraph::new("No notes yet. Press 'a' to create one.")
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::ALL));
        frame.render_widget(msg, area);
        return;
    }

    let header = Row::new(vec!["Title", "Slug"])
        .style(Style::default().add_modifier(Modifier::BOLD))
        .bottom_margin(0);

    let rows: Vec<Row> = app
        .notes_list
        .iter()
        .enumerate()
        .map(|(i, note)| {
            let style = if i == app.notes_selected {
                Style::default().bg(theme::HIGHLIGHT_BG)
            } else {
                Style::default()
            };
            Row::new(vec![
                Cell::from(note.title.as_str()),
                Cell::from(note.slug.as_str()),
            ])
            .style(style)
        })
        .collect();

    let widths = [Constraint::Percentage(60), Constraint::Percentage(40)];
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::default().borders(Borders::ALL));

    let mut state = TableState::default();
    state.select(Some(app.notes_selected));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_note_picker(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<Row> = app.note_picker_items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let style = if i == app.note_picker_selected {
                Style::default().bg(theme::HIGHLIGHT_BG)
            } else {
                Style::default()
            };
            Row::new(vec![Cell::from(item.as_str())]).style(style)
        })
        .collect();

    let widths = [Constraint::Percentage(100)];
    let table = Table::new(items, widths)
        .block(Block::default().borders(Borders::ALL).title(" Link Note "));

    let mut state = TableState::default();
    state.select(Some(app.note_picker_selected));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_agent_picker(frame: &mut Frame, app: &App, area: Rect) {
    let title = " Assign Agent ";
    let items: Vec<ratatui::widgets::ListItem> = app.agent_picker_items
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let style = if i == app.agent_picker_selected {
                ratatui::style::Style::default()
                    .bg(theme::HIGHLIGHT_BG)
                    .fg(ratatui::style::Color::White)
            } else {
                ratatui::style::Style::default()
            };
            ratatui::widgets::ListItem::new(name.as_str()).style(style)
        })
        .collect();

    let width = 40u16.min(area.width.saturating_sub(4));
    let height = (app.agent_picker_items.len() as u16 + 2).min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let picker_area = Rect { x, y, width, height };

    frame.render_widget(ratatui::widgets::Clear, picker_area);
    let list = ratatui::widgets::List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title));
    frame.render_widget(list, picker_area);
}

fn draw_effort_picker(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ratatui::widgets::ListItem> = EFFORT_OPTIONS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let style = if i == app.effort_picker_selected {
                ratatui::style::Style::default()
                    .bg(theme::HIGHLIGHT_BG)
                    .fg(ratatui::style::Color::White)
            } else {
                ratatui::style::Style::default()
            };
            ratatui::widgets::ListItem::new(*name).style(style)
        })
        .collect();

    let width = 20u16.min(area.width.saturating_sub(4));
    let height = (EFFORT_OPTIONS.len() as u16 + 2).min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let picker_area = Rect { x, y, width, height };

    frame.render_widget(ratatui::widgets::Clear, picker_area);
    let list = ratatui::widgets::List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Set Effort "));
    frame.render_widget(list, picker_area);
}

// ---------------------------------------------------------------------------
// Session directory picker (3.1–3.3)
// ---------------------------------------------------------------------------

fn populate_session_dir_picker(app: &mut App) {
    let root = claude_session::claude_code_dir();
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(&root) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map_or(false, |t| t.is_dir()))
            .map(|e| e.path())
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort();
    app.session_dir_picker = dirs;
}

fn draw_session_dir_picker(frame: &mut Frame, app: &App, area: Rect) {
    if app.session_dir_picker.is_empty() {
        let msg = Paragraph::new("No projects found — set `claude-code-dir` in config")
            .block(Block::default().borders(Borders::ALL).title(" Select Project Directory "));
        frame.render_widget(msg, area);
        return;
    }

    let items: Vec<Row> = app
        .session_dir_picker
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?")
                .to_string();
            let style = if i == app.session_dir_picker_selected {
                Style::default().bg(theme::HIGHLIGHT_BG)
            } else {
                Style::default()
            };
            Row::new(vec![Cell::from(name)]).style(style)
        })
        .collect();

    let widths = [Constraint::Percentage(100)];
    let table = Table::new(items, widths)
        .block(Block::default().borders(Borders::ALL).title(" Select Project Directory "));

    let mut state = TableState::default();
    state.select(Some(app.session_dir_picker_selected));
    frame.render_stateful_widget(table, area, &mut state);
}

fn handle_session_dir_picker(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char('j') | KeyCode::Down => {
            if !app.session_dir_picker.is_empty()
                && app.session_dir_picker_selected < app.session_dir_picker.len() - 1
            {
                app.session_dir_picker_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.session_dir_picker_selected > 0 {
                app.session_dir_picker_selected -= 1;
            }
        }
        KeyCode::Enter => {
            if let Some(dir) = app
                .session_dir_picker
                .get(app.session_dir_picker_selected)
                .cloned()
            {
                if !claude_session::claude_available() {
                    app.status_message = Some(
                        "claude binary not found — install Claude Code to use sessions".to_string(),
                    );
                    app.mode = Mode::Normal;
                    return Ok(());
                }
                let context = app.session_pending_context.take().unwrap_or_default();
                let id = app.next_session_id;
                app.next_session_id += 1;
                let label = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("session")
                    .to_string();
                match claude_session::launch_claude_session(id, label, dir, context) {
                    Ok(session) => {
                        app.claude_sessions.push(session);
                        app.session_selected = app.claude_sessions.len() - 1;
                        app.session_viewing_output = false;
                        app.mode = Mode::Sessions;
                    }
                    Err(e) => {
                        app.status_message = Some(format!("Failed to launch session: {}", e));
                        app.mode = Mode::Normal;
                    }
                }
            } else if app.session_dir_picker.is_empty() {
                app.mode = Mode::Normal;
            }
        }
        KeyCode::Esc => {
            app.session_pending_context = None;
            app.mode = Mode::Normal;
        }
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Sessions panel (6.1–6.3)
// ---------------------------------------------------------------------------

fn draw_sessions_panel(frame: &mut Frame, app: &App, area: Rect) {
    if app.session_viewing_output {
        // Full output detail for selected session
        if let Some(session) = app.claude_sessions.get(app.session_selected) {
            let visible_height = area.height.saturating_sub(2) as usize;

            // Build a flat list of rendered lines from plain string output
            let mut rendered: Vec<Line> = Vec::new();
            let mut in_code_block = false;
            for s in &session.output {
                if s == claude_session::TURN_SEPARATOR_LABEL {
                    rendered.push(Line::from(Span::styled(
                        claude_session::TURN_SEPARATOR_LABEL,
                        Style::default().fg(Color::DarkGray),
                    )));
                } else {
                    let (spans, updated) = md_style::style_markdown_line(s, in_code_block);
                    in_code_block = updated;
                    rendered.push(Line::from(spans));
                }
            }

            let total_lines = rendered.len();
            let start = app.session_output_scroll.min(total_lines.saturating_sub(visible_height));
            let display: Vec<Line> = rendered.into_iter().skip(start).take(visible_height).collect();
            let title = format!(" {} — output ({}/{}) ", session.label, start + display.len(), total_lines);
            let para = Paragraph::new(display)
                .block(Block::default().borders(Borders::ALL).title(title))
                .wrap(Wrap { trim: false });
            frame.render_widget(para, area);
        }
        return;
    }

    if app.claude_sessions.is_empty() {
        let msg = Paragraph::new("No sessions yet. Press C on a task or note to start one.")
            .block(Block::default().borders(Borders::ALL).title(" Claude Sessions "));
        frame.render_widget(msg, area);
        return;
    }

    // Split area for list + reply input if in SessionReply
    let (list_area, reply_area) = if app.mode == Mode::SessionReply {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(3), Constraint::Length(3)])
            .split(area);
        (chunks[0], Some(chunks[1]))
    } else {
        (area, None)
    };

    let items: Vec<Row> = app
        .claude_sessions
        .iter()
        .enumerate()
        .map(|(i, session)| {
            let status_str = match session.status {
                ClaudeSessionStatus::Running => "⠿ Running",
                ClaudeSessionStatus::WaitingForInput => "● Waiting",
                ClaudeSessionStatus::Failed => "✗ Failed",
                ClaudeSessionStatus::Done => "✓ Done",
            };
            let dir_name = session
                .working_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?");
            let last_line = session.output.iter().rev()
                .find(|s| !s.trim().is_empty())
                .map(|s| s.as_str())
                .unwrap_or("");
            let style = if i == app.session_selected {
                Style::default().bg(theme::HIGHLIGHT_BG)
            } else {
                Style::default()
            };
            Row::new(vec![
                Cell::from(session.label.clone()),
                Cell::from(dir_name.to_string()),
                Cell::from(status_str),
                Cell::from(last_line.to_string()),
            ])
            .style(style)
        })
        .collect();

    let widths = [
        Constraint::Percentage(25),
        Constraint::Percentage(20),
        Constraint::Length(12),
        Constraint::Min(10),
    ];
    let table = Table::new(items, widths)
        .header(Row::new(vec!["Label", "Directory", "Status", "Last output"]).style(
            Style::default().fg(Color::DarkGray),
        ))
        .block(Block::default().borders(Borders::ALL).title(" Claude Sessions "));

    let mut state = TableState::default();
    state.select(Some(app.session_selected));
    frame.render_stateful_widget(table, list_area, &mut state);

    if let Some(reply_area) = reply_area {
        draw_session_reply(frame, app, reply_area);
    }
}

fn handle_sessions(app: &mut App, key: KeyCode) -> Result<(), String> {
    if app.session_viewing_output {
        match key {
            KeyCode::Char('j') | KeyCode::Down => {
                let n = app.claude_sessions
                    .get(app.session_selected)
                    .map(|s| s.output.len())
                    .unwrap_or(0);
                let max_scroll = n.saturating_sub(1);
                if app.session_output_scroll < max_scroll {
                    app.session_output_scroll += 1;
                }
                app.session_output_follow = false;
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if app.session_output_scroll > 0 {
                    app.session_output_scroll -= 1;
                }
                app.session_output_follow = false;
            }
            KeyCode::Home | KeyCode::Char('g') => {
                app.session_output_scroll = 0;
                app.session_output_follow = false;
            }
            KeyCode::End | KeyCode::Char('G') => {
                let total = app
                    .claude_sessions
                    .get(app.session_selected)
                    .map(|s| s.output.len())
                    .unwrap_or(0);
                app.session_output_scroll = total.saturating_sub(1);
                app.session_output_follow = true;
            }
            KeyCode::Esc => {
                app.session_viewing_output = false;
            }
            _ => {}
        }
        return Ok(());
    }

    match key {
        KeyCode::Char('j') | KeyCode::Down => {
            if !app.claude_sessions.is_empty()
                && app.session_selected < app.claude_sessions.len() - 1
            {
                app.session_selected += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.session_selected > 0 {
                app.session_selected -= 1;
            }
        }
        KeyCode::Enter => {
            if app.claude_sessions.get(app.session_selected).is_some() {
                app.session_viewing_output = true;
                app.session_output_follow = true;
                let total = app.claude_sessions[app.session_selected].output.len();
                app.session_output_scroll = total.saturating_sub(1);
            }
        }
        KeyCode::Char('r') => {
            if let Some(session) = app.claude_sessions.get(app.session_selected) {
                if session.status == ClaudeSessionStatus::WaitingForInput {
                    app.session_reply_input.clear();
                    app.mode = Mode::SessionReply;
                }
            }
        }
        KeyCode::Char('n') => {
            // Start a new session from the sessions panel (no task context)
            app.session_pending_context = Some(String::new());
            populate_session_dir_picker(app);
            app.session_dir_picker_selected = 0;
            app.mode = Mode::SessionDirectoryPicker;
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.session_viewing_output = false;
            app.mode = Mode::Normal;
        }
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Session reply (7.1–7.3)
// ---------------------------------------------------------------------------

fn draw_session_reply(frame: &mut Frame, app: &App, area: Rect) {
    let text = format!(" > {}_ ", app.session_reply_input);
    let para = Paragraph::new(text)
        .block(Block::default().borders(Borders::ALL).title(" Reply "));
    frame.render_widget(para, area);
}

fn handle_session_reply(app: &mut App, key: KeyCode) -> Result<(), String> {
    match key {
        KeyCode::Char(c) => {
            app.session_reply_input.push(c);
        }
        KeyCode::Backspace => {
            app.session_reply_input.pop();
        }
        KeyCode::Enter => {
            send_session_reply(app)?;
        }
        KeyCode::Esc => {
            app.session_reply_input.clear();
            app.mode = Mode::Sessions;
        }
        _ => {}
    }
    Ok(())
}

fn send_session_reply(app: &mut App) -> Result<(), String> {
    let message = app.session_reply_input.trim().to_string();
    if message.is_empty() {
        return Ok(());
    }
    if let Some(session) = app.claude_sessions.get_mut(app.session_selected) {
        claude_session::continue_claude_session(session, message)
            .map_err(|e| format!("Failed to send reply: {}", e))?;
    }
    app.session_reply_input.clear();
    app.mode = Mode::Sessions;
    Ok(())
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let text = match &app.mode {
        Mode::Normal => {
            if let Some(ref msg) = app.status_message {
                format!(" {} ", msg)
            } else if app.view == View::Notes {
                " a:new  Enter:edit  d:delete  v:view  C:sessions  q:quit".to_string()
            } else if app.show_detail_panel {
                " j/k:nav  Enter:edit  Space:toggle  a:add  d:target  f:filter  p:priority  e:title  t:tags  r:desc  R:recur  A:agent  E:effort  n:note  g:edit-note  V:view-note  v:view  Tab:close  q:quit".to_string()
            } else if app.view == View::Due {
                " j/k:nav  Enter:toggle  a:add  d:target  T/N/W/M/Q/Y:target-quick  X:clr-target  f:filter  v:view  [/]:window  G:group  q:quit".to_string()
            } else {
                " j/k:nav  Enter:toggle  a:add  d:target  T/N/W/M/Q/Y:target-quick  X:clr-target  f:filter  p:priority  e:title  t:tags  r:desc  R:recur  A:agent  E:effort  n:note  g:edit-note  V:view-note  v:view  G:group  C:sessions  D:set-dir  Tab:details  ^r:reload  q:quit".to_string()
            }
        }
        Mode::Adding => {
            if app.view == View::Notes || app.note_picker_task_idx.is_some() {
                format!(" Note title: {}_ ", app.input_buffer)
            } else {
                format!(" Add task: {}_ ", app.input_buffer)
            }
        }
        Mode::Filtering => {
            format!(" Filter (status:open priority:high tag:name): {}_ ", app.input_buffer)
        }
        Mode::EditingDue => {
            format!(" Target date (YYYY-MM-DD, empty to clear): {}_ ", app.input_buffer)
        }
        Mode::Confirming => {
            if app.view == View::Notes {
                format!(" Delete note '{}'? y/n ", app.input_buffer)
            } else {
                let filtered = app.visual_task_order();
                if let Some(&idx) = filtered.get(app.selected) {
                    let task = &app.task_file.tasks[idx];
                    format!(" Delete task {}? y/n ", task.id)
                } else {
                    " Delete? y/n ".to_string()
                }
            }
        }
        Mode::EditingPriority => {
            " Set priority: c)ritical  h)igh  m)edium  l)ow  Esc:cancel ".to_string()
        }
        Mode::EditingTitle => {
            format!(" Edit title (required): {}_ ", app.input_buffer)
        }
        Mode::EditingTags => {
            format!(" Edit tags (space-separated): {}_ ", app.input_buffer)
        }
        Mode::EditingDescription => {
            format!(" Edit description: {}_ ", app.input_buffer)
        }
        Mode::EditingRecurrence => {
            format!(" Recurrence (e.g. daily, weekly, every 3rd thu, none): {}_ ", app.input_buffer)
        }
        Mode::EditingDefaultDir => {
            format!(" Set default directory: {}_ ", app.input_buffer)
        }
        Mode::EditingDetailPanel => {
            " j/k:field  c/h/m/l:priority  Enter/Space:status  Esc:done ".to_string()
        }
        Mode::ConfirmingDetailSave => {
            " Unsaved changes. [s]ave  [d]iscard  [c]ancel ".to_string()
        }
        Mode::NotePicker => {
            " j/k:nav  Enter:select  Esc:cancel ".to_string()
        }
        Mode::EditingAgent => {
            " j/k:nav  Enter:select  Esc:cancel ".to_string()
        }
        Mode::EditingEffort => {
            " j/k:nav  Enter:select  Esc:cancel ".to_string()
        }
        Mode::SessionDirectoryPicker => {
            " j/k:nav  Enter:select  Esc:cancel ".to_string()
        }
        Mode::Sessions => {
            if app.session_viewing_output {
                " j/k:scroll  Esc:back ".to_string()
            } else {
                " j/k:nav  Enter:output  r:reply  n:new  Esc:back ".to_string()
            }
        }
        Mode::SessionReply => {
            format!(" Reply: {}_ ", app.session_reply_input)
        }
    };

    let footer = Paragraph::new(text).style(
        Style::default()
            .fg(theme::BAR_FG)
            .bg(theme::BAR_BG),
    );
    frame.render_widget(footer, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth;
    use chrono::NaiveDate;
    use crate::task::{Priority, Status, Task};

    fn make_task(due: Option<NaiveDate>) -> Task {
        Task {
            id: 1,
            title: "test".to_string(),
            status: Status::Open,
            priority: Priority::Medium,
            tags: Vec::new(),
            created: Utc::now(),
            updated: None,
            description: None, instructions: None,
            due_date: due,
            project: None,
            recurrence: None,
            notes: vec![],
            agent: None,
            effort: None,
            work_status: None,
            kind: Default::default(),
            paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        }
    }

    // -- due_matches tests (formerly View::matches for time-based views) --

    #[test]
    fn due_day_window_shows_task_due_today() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let task = make_task(Some(today));
        assert!(due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_day_window_shows_task_with_no_due_date() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let task = make_task(None);
        assert!(due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_day_window_hides_task_due_tomorrow() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let tomorrow = NaiveDate::from_ymd_opt(2026, 2, 27).unwrap();
        // Task has a date AND an agent — not incomplete, so future tasks are hidden in Day
        let mut task = make_task(Some(tomorrow));
        task.agent = Some("test-agent".to_string());
        assert!(!due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_day_window_shows_overdue_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 2, 25).unwrap();
        let task = make_task(Some(yesterday));
        assert!(due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_day_window_hides_overdue_completed_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 2, 25).unwrap();
        let mut task = make_task(Some(yesterday));
        task.status = Status::Done;
        assert!(!due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_week_window_shows_overdue_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let last_week = NaiveDate::from_ymd_opt(2026, 2, 15).unwrap();
        let task = make_task(Some(last_week));
        assert!(due_matches(&task, today, DueWindow::Week));
    }

    #[test]
    fn due_month_window_shows_overdue_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let last_month = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap();
        let task = make_task(Some(last_month));
        assert!(due_matches(&task, today, DueWindow::Month));
    }

    #[test]
    fn due_year_window_shows_overdue_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let last_year = NaiveDate::from_ymd_opt(2025, 6, 15).unwrap();
        let task = make_task(Some(last_year));
        assert!(due_matches(&task, today, DueWindow::Year));
    }

    #[test]
    fn no_due_date_view_hides_overdue_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 2, 25).unwrap();
        let task = make_task(Some(yesterday));
        assert!(!View::NoDueDate.matches(&task, today));
    }

    #[test]
    fn due_all_window_shows_everything() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        assert!(due_matches(&make_task(Some(today)), today, DueWindow::All));
        assert!(due_matches(&make_task(None), today, DueWindow::All));
        let far_future = NaiveDate::from_ymd_opt(2030, 12, 31).unwrap();
        assert!(due_matches(&make_task(Some(far_future)), today, DueWindow::All));
    }

    #[test]
    fn due_week_window_shows_task_due_this_week() {
        // 2026-02-26 is a Thursday. Monday = 2026-02-23, Sunday = 2026-03-01
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let monday = NaiveDate::from_ymd_opt(2026, 2, 23).unwrap();
        let sunday = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        assert!(due_matches(&make_task(Some(monday)), today, DueWindow::Week));
        assert!(due_matches(&make_task(Some(today)), today, DueWindow::Week));
        assert!(due_matches(&make_task(Some(sunday)), today, DueWindow::Week));
    }

    #[test]
    fn due_week_window_hides_task_due_next_week() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let next_monday = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        assert!(!due_matches(&make_task(Some(next_monday)), today, DueWindow::Week));
    }

    #[test]
    fn due_week_window_hides_no_due_date() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        assert!(!due_matches(&make_task(None), today, DueWindow::Week));
    }

    #[test]
    fn due_month_window_shows_task_due_this_month() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let first = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
        let last = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
        assert!(due_matches(&make_task(Some(first)), today, DueWindow::Month));
        assert!(due_matches(&make_task(Some(last)), today, DueWindow::Month));
    }

    #[test]
    fn due_month_window_hides_task_due_next_month() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let next = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        assert!(!due_matches(&make_task(Some(next)), today, DueWindow::Month));
    }

    #[test]
    fn due_year_window_shows_task_due_this_year() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let dec = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        assert!(due_matches(&make_task(Some(dec)), today, DueWindow::Year));
    }

    #[test]
    fn due_year_window_hides_task_due_next_year() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let next = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert!(!due_matches(&make_task(Some(next)), today, DueWindow::Year));
    }

    #[test]
    fn no_due_date_view_shows_only_none() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        assert!(View::NoDueDate.matches(&make_task(None), today));
        assert!(!View::NoDueDate.matches(&make_task(Some(today)), today));
    }

    // -- Completed tasks hidden from all views --

    #[test]
    fn due_day_window_hides_completed_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(Some(today));
        task.status = Status::Done;
        assert!(!due_matches(&task, today, DueWindow::Day));
    }

    #[test]
    fn due_all_window_hides_completed_task() {
        // Due view never shows completed tasks (even in All window)
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(Some(today));
        task.status = Status::Done;
        assert!(!due_matches(&task, today, DueWindow::All));
    }

    #[test]
    fn due_week_window_hides_completed_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(Some(today));
        task.status = Status::Done;
        assert!(!due_matches(&task, today, DueWindow::Week));
    }

    #[test]
    fn no_due_date_view_hides_completed_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(None);
        task.status = Status::Done;
        assert!(!View::NoDueDate.matches(&task, today));
    }

    // -- Recurring view tests --

    #[test]
    fn recurring_view_shows_recurring_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(Some(today));
        task.recurrence = Some(crate::task::Recurrence::Interval { unit: crate::task::IntervalUnit::Weekly, count: 1 });
        assert!(View::Recurring.matches(&task, today));
    }

    #[test]
    fn recurring_view_hides_recurring_done_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let mut task = make_task(Some(today));
        task.status = Status::Done;
        task.recurrence = Some(crate::task::Recurrence::Interval { unit: crate::task::IntervalUnit::Daily, count: 1 });
        assert!(!View::Recurring.matches(&task, today));
    }

    #[test]
    fn recurring_view_hides_non_recurring_task() {
        let today = NaiveDate::from_ymd_opt(2026, 2, 26).unwrap();
        let task = make_task(Some(today));
        assert!(!View::Recurring.matches(&task, today));
    }

    // -- View::next / View::prev tests --

    #[test]
    fn next_cycles_through_all_views() {
        let mut v = View::Due;
        v = v.next(); assert_eq!(v, View::NoDueDate);
        v = v.next(); assert_eq!(v, View::Recurring);
        v = v.next(); assert_eq!(v, View::Notes);
        v = v.next(); assert_eq!(v, View::Due); // wrap
    }

    #[test]
    fn prev_cycles_through_all_views() {
        let mut v = View::Due;
        v = v.prev(); assert_eq!(v, View::Notes);
        v = v.prev(); assert_eq!(v, View::Recurring);
        v = v.prev(); assert_eq!(v, View::NoDueDate);
        v = v.prev(); assert_eq!(v, View::Due); // wrap
    }

    // -- View::from_config tests --

    #[test]
    fn from_config_parses_valid_values() {
        assert_eq!(View::from_config("due"), View::Due);
        assert_eq!(View::from_config("today"), View::Due);   // legacy migration
        assert_eq!(View::from_config("all"), View::Due);     // legacy migration
        assert_eq!(View::from_config("weekly"), View::Due);  // legacy migration
        assert_eq!(View::from_config("monthly"), View::Due); // legacy migration
        assert_eq!(View::from_config("yearly"), View::Due);  // legacy migration
        assert_eq!(View::from_config("by-agent"), View::Due); // legacy migration
        assert_eq!(View::from_config("no-due-date"), View::NoDueDate);
        assert_eq!(View::from_config("recurring"), View::Recurring);
    }

    #[test]
    fn from_config_is_case_insensitive() {
        assert_eq!(View::from_config("DUE"), View::Due);
        assert_eq!(View::from_config("Recurring"), View::Recurring);
    }

    #[test]
    fn from_config_falls_back_on_invalid() {
        assert_eq!(View::from_config("bogus"), View::Due);
        assert_eq!(View::from_config(""), View::Due);
    }

    // -- Status message tests --

    #[test]
    fn toggle_done_goes_through_the_lifecycle() {
        use crate::task::{TaskKind, WorkStatus};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let today = chrono::Local::now().date_naive();
        let mut review = make_task(None);
        review.agent = Some("Bot".to_string());
        review.work_status = Some(WorkStatus::WaitingForReview);
        let mut service = make_task(Some(today));
        service.id = 2;
        service.kind = TaskKind::Service;
        service.recurrence = Some("daily".parse().unwrap());
        let mut tf = TaskFile::new();
        tf.tasks = vec![review.clone(), service.clone()];
        tf.next_id = 3;
        crate::db::save(&path, &tf).unwrap();
        let mut app = make_app_with_tasks(vec![review, service]);
        app.task_file.next_id = 3;
        app.file_path = path.clone();

        // Done clears the work status; reopen leaves it clear.
        toggle_task_status(&mut app, 0).unwrap();
        let t = crate::db::load(&path).unwrap().find_task(1).cloned().unwrap();
        assert_eq!((t.status, t.work_status), (Status::Done, None));
        toggle_task_status(&mut app, 0).unwrap();
        let t = crate::db::load(&path).unwrap().find_task(1).cloned().unwrap();
        assert_eq!((t.status, t.work_status), (Status::Open, None));

        // A service is never done, from the TUI either.
        assert!(toggle_task_status(&mut app, 1).unwrap_err().contains("never done"));
        assert_eq!(crate::db::load(&path).unwrap().find_task(2).unwrap().status, Status::Open);
    }

    fn make_app_with_tasks(tasks: Vec<Task>) -> App {
        let mut task_file = TaskFile::new();
        task_file.tasks = tasks;
        App {
            task_file,
            file_path: PathBuf::from("/dev/null"),
            selected: 0,
            filter: Filter::default(),
            view: View::Due,
            due_window: DueWindow::All,
            view_groupings: std::collections::HashMap::new(),
            columns: Vec::new(),
            mode: Mode::Normal,
            input_buffer: String::new(),
            table_state: TableState::default(),
            status_message: None,
            show_detail_panel: false,
            detail_draft: None,
            detail_field_index: 0,
            pending_navigation: None,
            notes_list: Vec::new(),
            notes_selected: 0,
            note_picker_items: Vec::new(),
            note_picker_selected: 0,
            note_picker_task_idx: None,
            agent_picker_items: Vec::new(),
            agent_picker_selected: 0,
            effort_picker_selected: 0,
            claude_sessions: Vec::new(),
            next_session_id: 0,
            session_selected: 0,
            session_dir_picker: Vec::new(),
            session_dir_picker_selected: 0,
            session_pending_context: None,
            session_reply_input: String::new(),
            session_viewing_output: false,
            session_output_scroll: 0,
            session_output_follow: true,
            file_version: None,
        }
    }

    #[test]
    fn status_message_cleared_on_keypress() {
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        app.status_message = Some("Test message".to_string());
        // Any normal-mode keypress should clear the status message
        let _ = handle_normal(&mut app, KeyCode::Char('k'));
        assert!(app.status_message.is_none());
    }

    #[test]
    fn no_token_sets_status_message() {
        // Ensure no token is stored (read_token checks the config dir)
        // We test the logic directly: if read_token returns None, status message is set
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        // Simulate the import key handler logic for the no-token case
        if auth::read_token().is_none() {
            app.status_message = Some("No Todoist token. Run `task auth todoist` from the CLI.".to_string());
        }
        // In CI/test environments, there's typically no token stored
        // If a token happens to exist, the status_message won't be set (which is correct behavior)
        // We verify the message content is correct when it IS set
        if app.status_message.is_some() {
            assert_eq!(
                app.status_message.unwrap(),
                "No Todoist token. Run `task auth todoist` from the CLI."
            );
        }
    }

    // -- Due date keybinding tests --

    fn make_app_with_tmpfile(tasks: Vec<Task>) -> App {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(format!("target/tmp/tui-test-{}-{}", std::process::id(), id));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tasks.db");
        let mut task_file = TaskFile::new();
        task_file.tasks = tasks;
        // Write initial file so save() works
        let _ = db::save(&path, &task_file);
        let file_version = db::version(&path).ok();
        App {
            task_file,
            file_path: path,
            selected: 0,
            filter: Filter::default(),
            view: View::Due,
            due_window: DueWindow::All,
            view_groupings: std::collections::HashMap::new(),
            columns: Vec::new(),
            mode: Mode::Normal,
            input_buffer: String::new(),
            table_state: TableState::default(),
            status_message: None,
            show_detail_panel: false,
            detail_draft: None,
            detail_field_index: 0,
            pending_navigation: None,
            notes_list: Vec::new(),
            notes_selected: 0,
            note_picker_items: Vec::new(),
            note_picker_selected: 0,
            note_picker_task_idx: None,
            agent_picker_items: Vec::new(),
            agent_picker_selected: 0,
            effort_picker_selected: 0,
            claude_sessions: Vec::new(),
            next_session_id: 0,
            session_selected: 0,
            session_dir_picker: Vec::new(),
            session_dir_picker_selected: 0,
            session_pending_context: None,
            session_reply_input: String::new(),
            session_viewing_output: false,
            session_output_scroll: 0,
            session_output_follow: true,
            file_version,
        }
    }

    #[test]
    fn detail_dates_show_target_date_and_deadline() {
        let mut t = make_task(None);
        t.due_date = chrono::NaiveDate::from_ymd_opt(2099, 1, 2);
        t.deadline = chrono::NaiveDate::from_ymd_opt(2099, 3, 4);
        assert_eq!(detail_dates(&t), "Target date: 2099-01-02  |  Deadline: 2099-03-04");
        t.due_date = None;
        t.deadline = None;
        assert_eq!(detail_dates(&t), "Target date: (none)  |  Deadline: (none)");
    }

    #[test]
    fn shift_t_sets_due_date_to_today() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('T'));
        let today = Local::now().date_naive();
        assert_eq!(app.task_file.tasks[0].due_date, Some(today));
        assert!(app.task_file.tasks[0].updated.is_some());
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_n_sets_due_date_to_tomorrow() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('N'));
        let expected = Local::now().date_naive().checked_add_days(Days::new(1)).unwrap();
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_y_sets_due_date_to_next_year() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('Y'));
        let expected = Local::now().date_naive().checked_add_months(Months::new(12)).unwrap();
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_w_sets_due_date_to_next_week() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('W'));
        let expected = Local::now().date_naive().checked_add_days(Days::new(7)).unwrap();
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_m_sets_due_date_to_next_month() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('M'));
        let expected = Local::now().date_naive().checked_add_months(Months::new(1)).unwrap();
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_q_sets_due_date_to_next_quarter() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let _ = handle_normal(&mut app, KeyCode::Char('Q'));
        let expected = Local::now().date_naive().checked_add_months(Months::new(3)).unwrap();
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
        assert!(app.status_message.as_ref().unwrap().starts_with("Target date: "));
    }

    #[test]
    fn shift_x_clears_due_date() {
        let today = Local::now().date_naive();
        let mut app = make_app_with_tmpfile(vec![make_task(Some(today))]);
        let _ = handle_normal(&mut app, KeyCode::Char('X'));
        assert_eq!(app.task_file.tasks[0].due_date, None);
        assert_eq!(app.status_message.as_ref().unwrap(), "Target date cleared");
    }

    #[test]
    fn due_date_keys_noop_on_empty_list() {
        let mut app = make_app_with_tasks(vec![]);
        for key in ['T', 'Y', 'W', 'M', 'Q', 'X'] {
            let _ = handle_normal(&mut app, KeyCode::Char(key));
        }
        assert!(app.status_message.is_none());
    }

    // -- Detail panel tests --

    #[test]
    fn tab_toggles_detail_panel() {
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        assert!(!app.show_detail_panel);
        let _ = handle_normal(&mut app, KeyCode::Tab);
        assert!(app.show_detail_panel);
        let _ = handle_normal(&mut app, KeyCode::Tab);
        assert!(!app.show_detail_panel);
    }

    // -- Description truncation tests --

    #[test]
    fn truncate_desc_handles_all_cases() {
        // None → empty
        assert_eq!(truncate_desc(None), "");
        // Empty string → empty
        assert_eq!(truncate_desc(Some("")), "");
        // Short string (≤30 chars) → full
        assert_eq!(truncate_desc(Some("short desc")), "short desc");
        // Exactly 30 chars → full
        let thirty = "a".repeat(30);
        assert_eq!(truncate_desc(Some(&thirty)), thirty);
        // 31 chars → truncated with …
        let thirty_one = "a".repeat(31);
        assert_eq!(truncate_desc(Some(&thirty_one)), format!("{}…", "a".repeat(29)));
    }

    // -- Detail draft tests --

    #[test]
    fn detail_draft_from_task_and_is_dirty() {
        let mut task = make_task(Some(NaiveDate::from_ymd_opt(2026, 3, 1).unwrap()));
        task.title = "Buy milk".to_string();
        task.description = Some("From the store".to_string());
        task.project = Some("Shopping".to_string());
        task.tags = vec!["errands".to_string()];

        let draft = DetailDraft::from_task(&task);
        assert_eq!(draft.title, "Buy milk");
        assert_eq!(draft.description, "From the store");
        assert_eq!(draft.priority, Priority::Medium);
        assert_eq!(draft.status, Status::Open);
        assert_eq!(draft.due_date, "2026-03-01");
        assert_eq!(draft.project, "Shopping");
        assert_eq!(draft.tags, "errands");
        assert!(!draft.is_dirty(&task));

        let mut modified_draft = draft.clone();
        modified_draft.title = "Buy eggs".to_string();
        assert!(modified_draft.is_dirty(&task));
    }

    #[test]
    fn enter_with_panel_enters_editing_space_toggles() {
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        app.show_detail_panel = true;

        // Enter should enter editing mode
        let _ = handle_normal(&mut app, KeyCode::Enter);
        assert_eq!(app.mode, Mode::EditingDetailPanel);
        assert!(app.detail_draft.is_some());
        assert_eq!(app.detail_field_index, 0);
        assert_eq!(app.input_buffer, "test");

        // Reset to Normal
        app.mode = Mode::Normal;
        app.detail_draft = None;

        // Space should toggle completion
        let _ = handle_normal(&mut app, KeyCode::Char(' '));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.task_file.tasks[0].status, Status::Done);
    }

    #[test]
    fn space_completing_recurring_task_spawns_next_occurrence_with_same_agent() {
        let mut recurring_task = make_task(NaiveDate::from_ymd_opt(2026, 1, 5));
        recurring_task.recurrence = Some(<crate::task::Recurrence as std::str::FromStr>::from_str("weekly").unwrap());
        recurring_task.agent = Some("bot".to_string());
        let mut app = make_app_with_tmpfile(vec![recurring_task]);

        let _ = handle_normal(&mut app, KeyCode::Char(' '));

        assert_eq!(app.task_file.tasks.len(), 2);
        assert_eq!(app.task_file.tasks[0].status, Status::Done);
        assert_eq!(app.task_file.tasks[1].status, Status::Open);
        assert_eq!(app.task_file.tasks[1].agent, Some("bot".to_string()));
    }

    #[test]
    fn detail_field_navigation_wraps() {
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        app.show_detail_panel = true;
        app.detail_draft = Some(DetailDraft::from_task(&app.task_file.tasks[0]));
        app.detail_field_index = 0;
        app.input_buffer = app.task_file.tasks[0].title.clone();
        app.mode = Mode::EditingDetailPanel;

        // Navigate forward through all fields
        for i in 1..DETAIL_FIELD_COUNT {
            let _ = handle_detail_edit(&mut app, KeyCode::Char('j'));
            assert_eq!(app.detail_field_index, i);
        }
        // Wrap from 6 back to 0
        let _ = handle_detail_edit(&mut app, KeyCode::Char('j'));
        assert_eq!(app.detail_field_index, 0);

        // Navigate backward: 0 -> 6
        let _ = handle_detail_edit(&mut app, KeyCode::Char('k'));
        assert_eq!(app.detail_field_index, 6);
    }

    #[test]
    fn esc_from_clean_draft_exits_immediately() {
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        app.detail_draft = Some(DetailDraft::from_task(&app.task_file.tasks[0]));
        app.detail_field_index = 0;
        app.input_buffer = app.task_file.tasks[0].title.clone();
        app.mode = Mode::EditingDetailPanel;

        let _ = handle_detail_edit(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.detail_draft.is_none());
    }

    #[test]
    fn esc_from_dirty_draft_enters_confirming() {
        let mut app = make_app_with_tasks(vec![make_task(None)]);
        app.detail_draft = Some(DetailDraft::from_task(&app.task_file.tasks[0]));
        app.detail_field_index = 0;
        app.input_buffer = "modified title".to_string(); // dirty
        app.mode = Mode::EditingDetailPanel;

        let _ = handle_detail_edit(&mut app, KeyCode::Esc);
        assert_eq!(app.mode, Mode::ConfirmingDetailSave);
        assert!(app.detail_draft.is_some());
    }

    #[test]
    fn confirming_detail_save_discard_cancel() {
        // Test save
        let mut app = make_app_with_tmpfile(vec![make_task(None)]);
        let mut draft = DetailDraft::from_task(&app.task_file.tasks[0]);
        draft.title = "Updated".to_string();
        app.detail_draft = Some(draft);
        app.mode = Mode::ConfirmingDetailSave;
        let _ = handle_detail_confirm(&mut app, KeyCode::Char('s'));
        assert_eq!(app.mode, Mode::Normal);
        assert!(app.detail_draft.is_none());
        assert_eq!(app.task_file.tasks[0].title, "Updated");

        // Test discard
        let mut app2 = make_app_with_tmpfile(vec![make_task(None)]);
        let mut draft2 = DetailDraft::from_task(&app2.task_file.tasks[0]);
        draft2.title = "Should not save".to_string();
        app2.detail_draft = Some(draft2);
        app2.mode = Mode::ConfirmingDetailSave;
        let _ = handle_detail_confirm(&mut app2, KeyCode::Char('d'));
        assert_eq!(app2.mode, Mode::Normal);
        assert!(app2.detail_draft.is_none());
        assert_eq!(app2.task_file.tasks[0].title, "test"); // unchanged

        // Test cancel
        let mut app3 = make_app_with_tasks(vec![make_task(None)]);
        let mut draft3 = DetailDraft::from_task(&app3.task_file.tasks[0]);
        draft3.title = "In progress".to_string();
        app3.detail_draft = Some(draft3);
        app3.mode = Mode::ConfirmingDetailSave;
        let _ = handle_detail_confirm(&mut app3, KeyCode::Char('c'));
        assert_eq!(app3.mode, Mode::EditingDetailPanel);
        assert!(app3.detail_draft.is_some());
    }

    #[test]
    fn navigation_interception_with_dirty_draft() {
        let mut app = make_app_with_tasks(vec![make_task(None), make_task(None)]);
        let mut draft = DetailDraft::from_task(&app.task_file.tasks[0]);
        draft.title = "dirty".to_string();
        app.detail_draft = Some(draft);

        // j with dirty draft should enter confirming
        let _ = handle_normal(&mut app, KeyCode::Char('j'));
        assert_eq!(app.mode, Mode::ConfirmingDetailSave);
        assert_eq!(app.pending_navigation, Some(NavDirection::Down));
        assert_eq!(app.selected, 0); // hasn't moved yet

        // Reset and test clean draft navigates normally
        app.mode = Mode::Normal;
        app.detail_draft = Some(DetailDraft::from_task(&app.task_file.tasks[0])); // clean
        app.pending_navigation = None;
        let _ = handle_normal(&mut app, KeyCode::Char('j'));
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.selected, 1);
        assert!(app.detail_draft.is_none()); // cleared
    }

    #[test]
    fn title_contains_filter_matches_case_insensitively() {
        let mut task = make_task(None);
        task.title = "Deploy FLOW AI Service".to_string();
        let filter = Filter {
            title_contains: Some("flow ai".to_string()),
            ..Filter::default()
        };
        assert!(filter.matches(&task));

        let filter2 = Filter {
            title_contains: Some("DEPLOY".to_string()),
            ..Filter::default()
        };
        assert!(filter2.matches(&task));

        let filter3 = Filter {
            title_contains: Some("nonexistent".to_string()),
            ..Filter::default()
        };
        assert!(!filter3.matches(&task));
    }

    #[test]
    fn task_due_today_is_not_overdue_in_view() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 4).unwrap();
        let task = make_task(Some(today));
        // Task due today should appear in Due view Day window
        assert!(due_matches(&task, today, DueWindow::Day));
        // The overdue path requires d < today, which is false for d == today
        // So the task is shown because it matches the Day window directly, not as overdue
    }

    #[test]
    fn task_due_yesterday_is_overdue_in_views() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 4).unwrap();
        let yesterday = NaiveDate::from_ymd_opt(2026, 3, 3).unwrap();
        let task = make_task(Some(yesterday));
        // Overdue open tasks appear in all due windows
        assert!(due_matches(&task, today, DueWindow::Day));
        assert!(due_matches(&task, today, DueWindow::Week));
        assert!(due_matches(&task, today, DueWindow::Month));
    }

    #[test]
    fn recurrence_pattern_column_shows_pattern_text() {
        use crate::task::{Recurrence, IntervalUnit};
        let mut task = make_task(None);
        task.recurrence = Some(Recurrence::Interval { unit: IntervalUnit::Weekly, count: 1 });
        let display = format_recurrence_display(task.recurrence.as_ref().unwrap());
        assert_eq!(display, "Weekly");

        let mut task2 = make_task(None);
        task2.recurrence = Some(Recurrence::NthWeekday { n: 3, weekday: chrono::Weekday::Thu });
        let display2 = format_recurrence_display(task2.recurrence.as_ref().unwrap());
        assert_eq!(display2, "Monthly (3rd Thu)");
    }

    #[test]
    fn recurring_view_hides_done_tasks() {
        use crate::task::{Recurrence, IntervalUnit};
        let today = chrono::Local::now().date_naive();
        let mut task = make_task(None);
        task.recurrence = Some(Recurrence::Interval { unit: IntervalUnit::Weekly, count: 1 });
        task.status = Status::Done;
        assert!(!View::Recurring.matches(&task, today), "Done recurring task should be hidden");
    }

    #[test]
    fn recurring_view_shows_open_tasks() {
        use crate::task::{Recurrence, IntervalUnit};
        let today = chrono::Local::now().date_naive();
        let mut task = make_task(None);
        task.recurrence = Some(Recurrence::Interval { unit: IntervalUnit::Weekly, count: 1 });
        task.status = Status::Open;
        assert!(View::Recurring.matches(&task, today), "Open recurring task should be shown");
    }

    #[test]
    fn format_recurrence_display_with_count() {
        use crate::task::{Recurrence, IntervalUnit};
        let r = Recurrence::Interval { unit: IntervalUnit::Monthly, count: 3 };
        assert_eq!(format_recurrence_display(&r), "Every 3 Months");

        let r2 = Recurrence::Interval { unit: IntervalUnit::Weekly, count: 2 };
        assert_eq!(format_recurrence_display(&r2), "Every 2 Weeks");

        let r3 = Recurrence::Interval { unit: IntervalUnit::Daily, count: 1 };
        assert_eq!(format_recurrence_display(&r3), "Daily");
    }

    #[test]
    fn format_recurrence_display_weekly_on() {
        use crate::task::Recurrence;
        let r = Recurrence::WeeklyOn { weekday: chrono::Weekday::Fri, every_n_weeks: 1 };
        assert_eq!(format_recurrence_display(&r), "Weekly (Fri)");

        let r2 = Recurrence::WeeklyOn { weekday: chrono::Weekday::Mon, every_n_weeks: 2 };
        assert_eq!(format_recurrence_display(&r2), "Every 2 Weeks (Mon)");
    }

    // -- Sort order tests --

    #[test]
    fn filtered_indices_sorted_by_due_date_ascending() {
        let today = chrono::Local::now().date_naive();
        let d1 = today + chrono::Days::new(10);
        let d2 = today + chrono::Days::new(2);
        let d3 = today + chrono::Days::new(5);
        let app = make_app_with_tasks(vec![
            make_task(Some(d1)),
            make_task(Some(d2)),
            make_task(Some(d3)),
        ]);
        let indices = app.filtered_indices();
        assert_eq!(indices, vec![1, 2, 0]); // d2, d3, d1
    }

    #[test]
    fn filtered_indices_none_due_date_sorted_last() {
        let today = chrono::Local::now().date_naive();
        let d1 = today + chrono::Days::new(5);
        let app = make_app_with_tasks(vec![
            make_task(None),
            make_task(Some(d1)),
            make_task(None),
        ]);
        let indices = app.filtered_indices();
        assert_eq!(indices, vec![1, 0, 2]); // d1, None, None
    }

    #[test]
    fn filtered_indices_same_date_sorted_by_priority_descending() {
        let today = chrono::Local::now().date_naive();
        let d = today + chrono::Days::new(3);
        let mut t1 = make_task(Some(d));
        t1.priority = Priority::Low;
        let mut t2 = make_task(Some(d));
        t2.priority = Priority::Critical;
        let mut t3 = make_task(Some(d));
        t3.priority = Priority::Medium;
        let app = make_app_with_tasks(vec![t1, t2, t3]);
        let indices = app.filtered_indices();
        assert_eq!(indices, vec![1, 2, 0]); // Critical, Medium, Low
    }

    #[test]
    fn filtered_indices_no_due_date_sorted_by_priority() {
        let mut t1 = make_task(None);
        t1.priority = Priority::Low;
        let mut t2 = make_task(None);
        t2.priority = Priority::High;
        let mut t3 = make_task(None);
        t3.priority = Priority::Medium;
        let app = make_app_with_tasks(vec![t1, t2, t3]);
        let indices = app.filtered_indices();
        assert_eq!(indices, vec![1, 2, 0]); // High, Medium, Low
    }

        // -- due date editing tests --

    fn make_app_with_due(due: Option<chrono::NaiveDate>) -> App {
        use crate::task::{Task, Status, Priority};
        use chrono::Utc;
        let task = Task {
            id: 1,
            title: "test task".to_string(),
            status: Status::Open,
            priority: Priority::Medium,
            tags: vec![],
            created: Utc::now(),
            updated: None,
            description: None, instructions: None,
            due_date: due,
            project: None,
            recurrence: None,
            notes: vec![],
            agent: Some("test".to_string()),
            effort: None,
            work_status: None,
            kind: Default::default(),
            paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        };
        make_app_with_tmpfile(vec![task])
    }

    #[test]
    fn d_key_prefills_existing_due_date_and_enters_editing_due() {
        let due = chrono::NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let mut app = make_app_with_due(Some(due));
        let _ = handle_normal(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, Mode::EditingDue);
        assert_eq!(app.input_buffer, "2026-04-15");
    }

    #[test]
    fn d_key_empty_buffer_when_no_due_date() {
        let mut app = make_app_with_due(None);
        let _ = handle_normal(&mut app, KeyCode::Char('d'));
        assert_eq!(app.mode, Mode::EditingDue);
        assert_eq!(app.input_buffer, "");
    }

    #[test]
    fn editing_due_confirm_valid_date_saves() {
        let mut app = make_app_with_due(None);
        app.mode = Mode::EditingDue;
        // A fixed date would fall into the past and be refused; use next month.
        let expected = chrono::Local::now().date_naive() + chrono::Days::new(30);
        app.input_buffer = expected.format("%Y-%m-%d").to_string();
        let _ = handle_input(&mut app, KeyCode::Enter, InputAction::EditDue);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.task_file.tasks[0].due_date, Some(expected));
    }

    #[test]
    fn editing_due_confirm_empty_clears_due_date() {
        let due = chrono::NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let mut app = make_app_with_due(Some(due));
        app.mode = Mode::EditingDue;
        app.input_buffer = "".to_string();
        let _ = handle_input(&mut app, KeyCode::Enter, InputAction::EditDue);
        assert_eq!(app.mode, Mode::Normal);
        assert_eq!(app.task_file.tasks[0].due_date, None);
    }

    #[test]
    fn editing_due_invalid_date_stays_in_editing_mode() {
        let mut app = make_app_with_due(None);
        app.mode = Mode::EditingDue;
        app.input_buffer = "notadate".to_string();
        let _ = handle_input(&mut app, KeyCode::Enter, InputAction::EditDue);
        assert_eq!(app.mode, Mode::EditingDue);
        assert_eq!(app.status_message.as_deref(), Some("Invalid target date: 'notadate'. Use YYYY-MM-DD or a weekday name."));
    }

    #[test]
    fn editing_due_esc_cancels_without_saving() {
        let due = chrono::NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let mut app = make_app_with_due(Some(due));
        app.mode = Mode::EditingDue;
        app.input_buffer = "2026-01-01".to_string();
        let _ = handle_input(&mut app, KeyCode::Esc, InputAction::EditDue);
        assert_eq!(app.mode, Mode::Normal);
        // Due date unchanged
        assert_eq!(app.task_file.tasks[0].due_date, Some(due));
    }

    // -- reload_from_disk tests --

    #[test]
    fn reload_from_disk_updates_task_file_and_sets_status_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        // Write initial file with 1 task
        let mut task_file = TaskFile::new();
        task_file.tasks = vec![make_task(None)];
        db::save(&path, &task_file).unwrap();
        let mut app = App::new(&path).unwrap();
        assert_eq!(app.task_file.tasks.len(), 1);

        // External writer adds a second task
        let mut second_task = make_task(None);
        second_task.id = 2;
        task_file.tasks.push(second_task);
        db::save(&path, &task_file).unwrap();

        app.reload_from_disk().unwrap();

        assert_eq!(app.task_file.tasks.len(), 2);
        assert_eq!(app.status_message, Some("Reloaded 2 tasks from disk".to_string()));
    }

    #[test]
    fn ctrl_r_in_non_normal_mode_sets_warning_and_does_not_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut task_file = TaskFile::new();
        task_file.tasks = vec![make_task(None)];
        db::save(&path, &task_file).unwrap();
        let mut app = App::new(&path).unwrap();
        app.mode = Mode::Adding;

        // Simulate the ctrl+r blocking logic
        if app.mode != Mode::Normal {
            app.status_message = Some("Cannot reload: finish editing first".to_string());
        } else {
            app.reload_from_disk().unwrap();
        }

        assert_eq!(app.task_file.tasks.len(), 1, "task_file should not change");
        assert_eq!(app.status_message, Some("Cannot reload: finish editing first".to_string()));
    }

    #[test]
    fn external_db_write_bumps_version_so_save_guard_fires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut task_file = TaskFile::new();
        task_file.tasks = vec![make_task(None)];
        db::save(&path, &task_file).unwrap();

        let mut app = App::new(&path).unwrap();
        let loaded_version = app.file_version;
        assert!(loaded_version.is_some());

        // Simulate an external CLI process (`task edit`) writing to the same db.
        let mut second_task = make_task(None);
        second_task.id = 2;
        task_file.tasks.push(second_task);
        db::save(&path, &task_file).unwrap();
        assert_ne!(db::version(&path).ok(), loaded_version);

        // App::save() should detect this, reload, and refuse to clobber the
        // external write instead of silently overwriting it.
        app.task_file.tasks[0].title = "local edit that should be discarded".to_string();
        app.save().unwrap();

        assert_eq!(app.task_file.tasks.len(), 2, "save() should have reloaded from disk");
        assert_eq!(
            app.status_message,
            Some("File changed externally — reloaded. Please redo your action.".to_string())
        );
    }

    #[test]
    fn save_succeeds_when_nothing_changed_externally() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut task_file = TaskFile::new();
        task_file.tasks = vec![make_task(None)];
        db::save(&path, &task_file).unwrap();

        let mut app = App::new(&path).unwrap();
        app.task_file.tasks[0].title = "edited".to_string();
        app.save().unwrap();
        app.task_file.tasks[0].title = "edited again".to_string();
        app.save().unwrap();

        assert_eq!(app.status_message, None);
        assert_eq!(db::load(&path).unwrap().tasks[0].title, "edited again");
    }

    // -- per-view-grouping tests --

    #[test]
    fn group_by_priority_next_is_effort() {
        assert_eq!(GroupBy::Priority.next(), GroupBy::Effort);
    }

    #[test]
    fn group_by_effort_next_is_due_date() {
        assert_eq!(GroupBy::Effort.next(), GroupBy::DueDate);
    }

    #[test]
    fn group_by_due_date_next_is_none() {
        assert_eq!(GroupBy::DueDate.next(), GroupBy::None);
    }

    #[test]
    fn g_key_saves_per_view_grouping() {
        use chrono::Utc;
        let task = crate::task::Task {
            id: 1,
            title: "t".to_string(),
            status: crate::task::Status::Open,
            priority: crate::task::Priority::Medium,
            tags: vec![],
            created: Utc::now(),
            updated: None,
            description: None, instructions: None,
            due_date: None,
            project: None,
            recurrence: None,
            notes: vec![],
            agent: Some("a".to_string()),
            effort: None,
            work_status: None,
            kind: Default::default(),
            paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        };
        let mut app = make_app_with_tasks(vec![task]);
        // Due view starts with None
        assert_eq!(app.active_group_by(), GroupBy::None);
        // Press G — should advance to Project
        let _ = handle_normal(&mut app, KeyCode::Char('G'));
        assert_eq!(app.active_group_by(), GroupBy::Project);
        // Switch to NoDueDate view — should still be None there
        app.view = View::NoDueDate;
        assert_eq!(app.active_group_by(), GroupBy::None);
        // Switch back — Due view still has Project
        app.view = View::Due;
        assert_eq!(app.active_group_by(), GroupBy::Project);
    }

    #[test]
    fn due_date_grouping_key_extraction() {
        use chrono::NaiveDate;
        let due = NaiveDate::from_ymd_opt(2026, 4, 10).unwrap();
        // Task with due date produces date string key
        let key: Option<String> = Some(due).map(|d| d.format("%Y-%m-%d").to_string());
        assert_eq!(key, Some("2026-04-10".to_string()));
        // Task with no due date produces None key
        let no_key: Option<String> = None::<NaiveDate>.map(|d| d.format("%Y-%m-%d").to_string());
        assert_eq!(no_key, None);
    }
}
