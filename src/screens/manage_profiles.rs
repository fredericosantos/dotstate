use crate::components::footer::Footer;
use crate::components::header::Header;
use crate::config::Config;
use crate::keymap::{Action, Keymap};
use crate::screens::{ActionResult, RenderContext, Screen, ScreenAction, ScreenContext};
use crate::services::ProfileService;
use crate::styles::{theme, LIST_HIGHLIGHT_SYMBOL};
use crate::ui::Screen as ScreenId;
use crate::utils::{
    create_standard_layout, focused_border_style, layered_files, profile_tree,
    unfocused_border_style, MouseRegions, TreeRow,
};
use crate::widgets::{DialogVariant, TextInputWidget, TextInputWidgetExt};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::prelude::*;
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Wrap,
};
use std::collections::HashMap;
use std::path::Path;
use tracing::{error, info, warn};

/// Profile manager popup types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfilePopupType {
    None,
    Create,
    Switch,
    Rename,
    Delete,
}

/// Which field is focused in the create popup
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateField {
    Name,
    Description,
    InheritsFrom,
    CopyFrom,
}

/// Actions that can be processed by the manage profiles screen
#[derive(Debug, Clone)]
pub enum ProfileAction {
    /// Create a new profile
    CreateProfile {
        name: String,
        description: Option<String>,
        inherits: Option<String>,
        copy_from: Option<String>,
    },
    /// Switch to a different profile
    SwitchProfile { name: String },
    /// Rename an existing profile
    RenameProfile { old_name: String, new_name: String },
    /// Delete a profile
    DeleteProfile { name: String },
}

/// Profile manager component state
#[derive(Debug, Clone)]
pub struct ProfileManagerState {
    pub list_state: ListState,
    pub clickable_areas: MouseRegions<usize>,
    pub popup_type: ProfilePopupType,
    // Create popup state
    pub create_name_input: crate::utils::TextInput,
    pub create_description_input: crate::utils::TextInput,
    pub create_inherits_from: Option<usize>, // Index of profile to inherit from (None = no inheritance)
    pub create_copy_from: Option<usize>,     // Index of profile to copy from
    pub create_focused_field: CreateField,   // Which field is focused
    // Rename popup state
    pub rename_input: crate::utils::TextInput,
    // Delete popup state
    pub delete_confirm_input: crate::utils::TextInput,
    // Clickable areas for form fields (for mouse support)
    pub create_name_area: Option<Rect>,
    pub create_description_area: Option<Rect>,
    pub create_inherits_from_area: Option<Rect>,
    pub create_copy_from_area: Option<Rect>,
    // Cached profiles to reduce disk I/O, in tree (depth-first) order
    pub profiles: Vec<crate::utils::ProfileInfo>,
    // Tree layout for `profiles`: row `i` describes `profiles[i]`
    pub tree: Vec<TreeRow>,
    // Details pane: scroll offset, the largest valid offset and a page size, set while rendering
    pub details_scroll: u16,
    pub details_max_scroll: u16,
    pub details_page: u16,
    pub details_area: Option<Rect>,
    // Cached resolved files per profile (includes inherited + common)
    pub resolved_files: HashMap<String, Vec<crate::utils::ResolvedFile>>,
    // Validation error message
    pub error_message: Option<String>,
}

impl Default for ProfileManagerState {
    fn default() -> Self {
        Self {
            list_state: ListState::default(),
            clickable_areas: MouseRegions::new(),
            popup_type: ProfilePopupType::None,
            create_name_input: crate::utils::TextInput::new(),
            create_description_input: crate::utils::TextInput::new(),
            create_inherits_from: None,
            create_copy_from: None,
            create_focused_field: CreateField::Name,
            rename_input: crate::utils::TextInput::new(),
            delete_confirm_input: crate::utils::TextInput::new(),
            create_name_area: None,
            create_description_area: None,
            create_inherits_from_area: None,
            create_copy_from_area: None,
            profiles: Vec::new(),
            tree: Vec::new(),
            details_scroll: 0,
            details_max_scroll: 0,
            details_page: 1,
            details_area: None,
            resolved_files: HashMap::new(),
            error_message: None,
        }
    }
}

pub struct ManageProfilesScreen {
    pub state: ProfileManagerState,
}

impl Default for ManageProfilesScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl ManageProfilesScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: ProfileManagerState::default(),
        }
    }

    /// Refresh the cached profiles from disk
    pub fn refresh_profiles(&mut self, repo_path: &std::path::Path) -> Result<()> {
        let profiles = crate::services::ProfileService::get_profiles(repo_path)?;
        // Keep `profiles` in tree order so list indices, selection and every index-based action
        // stay consistent with what is drawn.
        let tree = profile_tree(&profiles);
        self.state.profiles = tree.iter().map(|r| profiles[r.index].clone()).collect();
        self.state.tree = tree
            .into_iter()
            .enumerate()
            .map(|(row, mut r)| {
                r.index = row;
                r
            })
            .collect();
        self.state.details_scroll = 0;

        // Cache resolved files for each profile
        self.state.resolved_files.clear();
        if let Ok(manifest) = crate::utils::ProfileManifest::load_or_backfill(repo_path) {
            for profile in &self.state.profiles {
                if let Ok(resolved) = manifest.resolve_files(&profile.name) {
                    self.state
                        .resolved_files
                        .insert(profile.name.clone(), resolved);
                }
            }
        }

        // Initialize list selection to first item if profiles exist
        if !self.state.profiles.is_empty() {
            self.state.list_state.select(Some(0));
        }
        Ok(())
    }

    /// Process a profile action and return the result.
    ///
    /// This is the main entry point for handling profile operations.
    /// It dispatches to the appropriate helper method based on the action type.
    pub fn process_action(
        &mut self,
        action: ProfileAction,
        config: &mut Config,
        config_path: &Path,
    ) -> Result<ActionResult> {
        match action {
            ProfileAction::CreateProfile {
                name,
                description,
                inherits,
                copy_from,
            } => self.create_profile(config, &name, description, inherits, copy_from),
            ProfileAction::SwitchProfile { name } => {
                self.switch_profile(config, config_path, &name)
            }
            ProfileAction::RenameProfile { old_name, new_name } => {
                self.rename_profile(config, config_path, &old_name, &new_name)
            }
            ProfileAction::DeleteProfile { name } => self.delete_profile(config, &name),
        }
    }

    /// Create a new profile.
    fn create_profile(
        &mut self,
        config: &Config,
        name: &str,
        description: Option<String>,
        inherits: Option<String>,
        copy_from: Option<String>,
    ) -> Result<ActionResult> {
        info!("Creating profile: {} (inherits: {:?})", name, inherits);

        match ProfileService::create_profile(
            &config.repo_path,
            name,
            description,
            inherits.clone(),
            copy_from,
        ) {
            Ok(sanitized_name) => {
                info!("Profile '{}' created successfully", sanitized_name);

                // Refresh the profiles list
                if let Err(e) = self.refresh_profiles(&config.repo_path) {
                    warn!("Failed to refresh profiles after creation: {}", e);
                }

                let inherit_msg = if inherits.is_some() {
                    format!(" (inherits {})", inherits.as_deref().unwrap_or(""))
                } else {
                    String::new()
                };
                Ok(ActionResult::ShowToast {
                    message: format!("Profile '{sanitized_name}' created{inherit_msg}"),
                    variant: crate::widgets::ToastVariant::Success,
                })
            }
            Err(e) => {
                error!("Failed to create profile '{}': {}", name, e);
                Ok(ActionResult::ShowDialog {
                    title: "Error Creating Profile".to_string(),
                    content: format!("Failed to create profile: {e}"),
                    variant: DialogVariant::Error,
                })
            }
        }
    }

    /// Switch to a different profile.
    fn switch_profile(
        &mut self,
        config: &mut Config,
        config_path: &Path,
        target_name: &str,
    ) -> Result<ActionResult> {
        info!(
            "Switching profile from '{}' to '{}'",
            config.active_profile, target_name
        );

        // Don't switch if already on this profile
        if config.active_profile == target_name {
            return Ok(ActionResult::ShowToast {
                message: format!("Already on profile '{target_name}'"),
                variant: crate::widgets::ToastVariant::Info,
            });
        }

        let old_profile = config.active_profile.clone();

        match ProfileService::switch_profile(
            &config.repo_path,
            &old_profile,
            target_name,
            config.backup_enabled,
        ) {
            Ok(result) => {
                info!(
                    "Profile switch complete: removed {} symlinks, created {}",
                    result.removed_count, result.created_count
                );

                // Update config with new active profile
                config.active_profile = target_name.to_string();
                if let Err(e) = config.save(config_path) {
                    error!("Failed to save config after profile switch: {}", e);
                    return Ok(ActionResult::ShowDialog {
                        title: "Warning".to_string(),
                        content: format!("Profile switched but failed to save config: {e}"),
                        variant: DialogVariant::Warning,
                    });
                }

                // Refresh the profiles list
                if let Err(e) = self.refresh_profiles(&config.repo_path) {
                    warn!("Failed to refresh profiles after switch: {}", e);
                }

                Ok(ActionResult::ShowToast {
                    message: format!("Switched to profile '{target_name}'"),
                    variant: crate::widgets::ToastVariant::Success,
                })
            }
            Err(e) => {
                error!("Failed to switch to profile '{}': {}", target_name, e);
                Ok(ActionResult::ShowDialog {
                    title: "Error Switching Profile".to_string(),
                    content: format!("Failed to switch profile: {e}"),
                    variant: DialogVariant::Error,
                })
            }
        }
    }

    /// Rename an existing profile.
    fn rename_profile(
        &mut self,
        config: &mut Config,
        config_path: &Path,
        old_name: &str,
        new_name: &str,
    ) -> Result<ActionResult> {
        info!("Renaming profile '{}' to '{}'", old_name, new_name);

        let is_active = config.active_profile == old_name;

        match ProfileService::rename_profile(
            &config.repo_path,
            old_name,
            new_name,
            is_active,
            config.backup_enabled,
        ) {
            Ok(outcome) => {
                info!("Profile renamed from '{}' to '{}'", old_name, outcome.name);

                // Update config if this was the active profile. The rename is
                // already persisted even when the symlink warning below is set:
                // the config must follow the new name, or every later operation
                // fails with "not found".
                if is_active {
                    config.active_profile = outcome.name.clone();
                    if let Err(e) = config.save(config_path) {
                        error!("Failed to save config after profile rename: {}", e);
                        return Ok(ActionResult::ShowDialog {
                            title: "Warning".to_string(),
                            content: format!("Profile renamed but failed to save config: {e}"),
                            variant: DialogVariant::Warning,
                        });
                    }
                }

                // Refresh the profiles list
                if let Err(e) = self.refresh_profiles(&config.repo_path) {
                    warn!("Failed to refresh profiles after rename: {}", e);
                }

                match outcome.symlink_error {
                    Some(e) => Ok(ActionResult::ShowDialog {
                        title: "Warning".to_string(),
                        content: format!(
                            "Profile renamed to '{}', but its symlinks could not be \
                             updated: {e}. Run 'dotstate activate' to recreate them.",
                            outcome.name
                        ),
                        variant: DialogVariant::Warning,
                    }),
                    None => Ok(ActionResult::ShowToast {
                        message: format!("Profile renamed to '{}'", outcome.name),
                        variant: crate::widgets::ToastVariant::Success,
                    }),
                }
            }
            Err(e) => {
                error!(
                    "Failed to rename profile '{}' to '{}': {}",
                    old_name, new_name, e
                );
                Ok(ActionResult::ShowDialog {
                    title: "Error Renaming Profile".to_string(),
                    content: format!("Failed to rename profile: {e}"),
                    variant: DialogVariant::Error,
                })
            }
        }
    }

    /// Delete a profile.
    fn delete_profile(&mut self, config: &Config, name: &str) -> Result<ActionResult> {
        info!("Deleting profile: {}", name);

        // Cannot delete active profile
        if config.active_profile == name {
            warn!("Attempted to delete active profile '{}'", name);
            return Ok(ActionResult::ShowDialog {
                title: "Cannot Delete Active Profile".to_string(),
                content: format!(
                    "Profile '{name}' is currently active.\nPlease switch to another profile first."
                ),
                variant: DialogVariant::Error,
            });
        }

        match ProfileService::delete_profile(&config.repo_path, name, &config.active_profile) {
            Ok(()) => {
                info!("Profile '{}' deleted successfully", name);

                // Refresh the profiles list
                if let Err(e) = self.refresh_profiles(&config.repo_path) {
                    warn!("Failed to refresh profiles after deletion: {}", e);
                }

                Ok(ActionResult::ShowToast {
                    message: format!("Profile '{name}' deleted"),
                    variant: crate::widgets::ToastVariant::Success,
                })
            }
            Err(e) => {
                error!("Failed to delete profile '{}': {}", name, e);
                Ok(ActionResult::ShowDialog {
                    title: "Error Deleting Profile".to_string(),
                    content: format!("Failed to delete profile: {e}"),
                    variant: DialogVariant::Error,
                })
            }
        }
    }

    fn get_action(&self, key: KeyCode, modifiers: KeyModifiers, keymap: &Keymap) -> Option<Action> {
        keymap.get_action(key, modifiers)
    }

    fn handle_mouse_event(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        _config: &Config,
    ) -> ScreenAction {
        let popup_open = self.state.popup_type != ProfilePopupType::None;

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let x = mouse.column;
                let y = mouse.row;

                // Handle clicks in create popup fields
                if self.state.popup_type == ProfilePopupType::Create {
                    if let Some(area) = self.state.create_name_area {
                        if x >= area.x
                            && x < area.x + area.width
                            && y >= area.y
                            && y < area.y + area.height
                        {
                            self.state.create_focused_field = CreateField::Name;
                            return ScreenAction::Refresh;
                        }
                    }
                    if let Some(area) = self.state.create_description_area {
                        if x >= area.x
                            && x < area.x + area.width
                            && y >= area.y
                            && y < area.y + area.height
                        {
                            self.state.create_focused_field = CreateField::Description;
                            return ScreenAction::Refresh;
                        }
                    }
                    if let Some(area) = self.state.create_inherits_from_area {
                        if x >= area.x
                            && x < area.x + area.width
                            && y >= area.y
                            && y < area.y + area.height
                        {
                            self.state.create_focused_field = CreateField::InheritsFrom;
                            return ScreenAction::Refresh;
                        }
                    }
                    if let Some(area) = self.state.create_copy_from_area {
                        if x >= area.x
                            && x < area.x + area.width
                            && y >= area.y
                            && y < area.y + area.height
                        {
                            self.state.create_focused_field = CreateField::CopyFrom;
                            return ScreenAction::Refresh;
                        }
                    }
                }

                // Handle clicks in background list (only when no popup is open)
                if !popup_open {
                    if let Some(&idx) = self.state.clickable_areas.hit_test(x, y) {
                        self.select_row(idx);
                        return ScreenAction::Refresh;
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if !popup_open => {
                let up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                // The wheel scrolls whichever pane the pointer is over.
                let over_details = self.state.details_area.is_some_and(|a| {
                    mouse.column >= a.x
                        && mouse.column < a.x + a.width
                        && mouse.row >= a.y
                        && mouse.row < a.y + a.height
                });
                if over_details {
                    self.scroll_details(if up { -3 } else { 3 });
                    return ScreenAction::Refresh;
                }
                let selected = self.state.list_state.selected().unwrap_or(0);
                let max = self.state.profiles.len().saturating_sub(1);
                if up && selected > 0 {
                    self.select_row(selected - 1);
                    return ScreenAction::Refresh;
                }
                if !up && selected < max {
                    self.select_row(selected + 1);
                    return ScreenAction::Refresh;
                }
            }
            _ => {}
        }
        ScreenAction::None
    }
    /// Render the profiles list on the left
    fn render_profiles_list(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        config: &Config,
    ) -> Result<()> {
        let t = theme();
        let icons = crate::icons::Icons::from_config(config);
        let glyphs = icons.tree_glyphs();
        let active_profile = &config.active_profile;

        let items: Vec<ListItem> = self
            .state
            .profiles
            .iter()
            .zip(&self.state.tree)
            .map(|(profile, row)| {
                let is_active = profile.name == *active_profile;
                // The leading column carries the active marker; the selected row is already
                // distinguished by its highlight colours, so there is no cursor glyph.
                let marker = if is_active {
                    icons.active_profile()
                } else {
                    " "
                };
                let name_style = if is_active {
                    Style::default()
                        .fg(t.text_emphasis)
                        .add_modifier(Modifier::BOLD)
                } else {
                    t.text_style()
                };

                let own = profile.synced_files.len();
                let total = self
                    .state
                    .resolved_files
                    .get(&profile.name)
                    .map_or(own, Vec::len);
                let meta = if total == own {
                    files_label(own)
                } else {
                    format!("{}, {own} own", files_label(total))
                };

                ListItem::new(Line::from(vec![
                    Span::styled(format!("{marker} "), name_style),
                    Span::styled(row.prefix(glyphs), Style::default().fg(t.text_muted)),
                    Span::styled(profile.name.clone(), name_style),
                    Span::styled(format!("  {meta}"), Style::default().fg(t.text_muted)),
                    // Flag profiles whose inheritance chain cannot resolve: the
                    // tree draws a missing parent as a root, but list/activate/switch
                    // reject them until the `inherits` entry is fixed.
                    Span::styled(
                        if row.broken_inheritance {
                            format!("  {} broken inheritance", icons.warning())
                        } else {
                            String::new()
                        },
                        Style::default().fg(t.warning),
                    ),
                ]))
            })
            .collect();

        let list = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(theme().border_type(false))
                    .title(" Profiles ")
                    .border_style(focused_border_style()),
            )
            .highlight_style(t.highlight_style());

        // Render with state
        frame.render_stateful_widget(list, area, &mut self.state.list_state);

        // Populate mouse regions for clickable list items
        self.state.clickable_areas.clear();
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let scroll_offset = self.state.list_state.offset();
        for i in 0..self.state.profiles.len() {
            if i < scroll_offset {
                continue;
            }
            let visible_row = (i - scroll_offset) as u16;
            if visible_row >= inner.height {
                break;
            }
            let row_area = Rect::new(inner.x, inner.y + visible_row, inner.width, 1);
            self.state.clickable_areas.add(row_area, i);
        }

        Ok(())
    }

    /// Render profile details on the right
    fn render_profile_details(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        config: &Config,
    ) -> Result<()> {
        let active_profile = &config.active_profile;
        let icons = crate::icons::Icons::from_config(config);
        let t = theme();

        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Profile Details ")
            .border_type(theme().border_type(false))
            .border_style(unfocused_border_style())
            .padding(ratatui::widgets::Padding::new(1, 1, 1, 1));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        self.state.details_area = Some(area);

        // Find selected profile (use selected index, fallback to active, then first)
        let profile = self
            .state
            .list_state
            .selected()
            .and_then(|idx| self.state.profiles.get(idx))
            .or_else(|| {
                self.state
                    .profiles
                    .iter()
                    .find(|p| p.name == *active_profile)
            })
            .or_else(|| self.state.profiles.first())
            .cloned();

        let Some(profile) = profile else {
            frame.render_widget(
                Paragraph::new("No profiles found.\n\nPress 'C' to create your first profile.")
                    .wrap(Wrap { trim: true }),
                inner,
            );
            self.state.details_max_scroll = 0;
            return Ok(());
        };

        let is_active = profile.name == *active_profile;
        let status = if is_active {
            (format!("{} Active", icons.active_profile()), t.success)
        } else {
            (
                format!("{} Inactive", icons.inactive_profile()),
                t.text_emphasis,
            )
        };
        let description = profile.description.as_deref().unwrap_or("No description");
        let width = usize::from(inner.width);
        let label = |text: &str| {
            Span::styled(
                text.to_string(),
                Style::default().fg(t.primary).add_modifier(Modifier::BOLD),
            )
        };

        // Fixed header: identity, status, inheritance chain, description.
        let mut header: Vec<Line> = vec![
            Line::from(vec![
                label("Name: "),
                Span::styled(profile.name.clone(), t.text_style()),
            ]),
            Line::from(vec![
                label("Status: "),
                Span::styled(status.0, Style::default().fg(status.1)),
            ]),
        ];
        let chain = crate::utils::ancestor_chain(&profile.name, &self.state.profiles);
        if !chain.is_empty() {
            header.push(Line::from(vec![
                label("Inherits: "),
                Span::styled(
                    truncate_to(&chain.join(" › "), width.saturating_sub(10)),
                    Style::default().fg(t.secondary),
                ),
            ]));
        }
        header.push(Line::from(vec![
            label("Description: "),
            Span::styled(
                truncate_to(description, width.saturating_sub(13)),
                Style::default().fg(t.text_muted),
            ),
        ]));

        // Scrolling body: files grouped by the layer that provides them.
        let resolved = self.state.resolved_files.get(&profile.name);
        let layers = match resolved {
            Some(resolved) => layered_files(&profile.name, &self.state.profiles, resolved),
            None => Vec::new(),
        };
        let total: usize = resolved.map_or(profile.synced_files.len(), Vec::len);
        let text_width = width.saturating_sub(1); // one column is kept for the scrollbar
        let mut body: Vec<Line> = vec![Line::from(Span::styled(
            if total == 0 {
                "No files synced".to_string()
            } else {
                format!("{} synced", files_label(total))
            },
            Style::default().fg(t.primary).add_modifier(Modifier::BOLD),
        ))];
        if resolved.is_none() {
            // No resolved view (manifest could not be loaded): fall back to the profile's own list.
            body.extend(profile.synced_files.iter().map(|f| {
                Line::from(Span::styled(
                    truncate_to(&format!("  • {f}"), text_width),
                    t.text_style(),
                ))
            }));
        }
        for layer in &layers {
            body.push(Line::from(""));
            let title = if layer.is_own { "own" } else { &layer.name };
            body.push(Line::from(vec![
                Span::styled(
                    title.to_string(),
                    Style::default().fg(t.tertiary).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", layer.files.len()),
                    Style::default().fg(t.text_muted),
                ),
            ]));
            body.extend(layer.files.iter().map(|f| {
                Line::from(Span::styled(
                    truncate_to(&format!("  • {f}"), text_width),
                    t.text_style(),
                ))
            }));
        }

        let header_height = (header.len() as u16 + 1).min(inner.height);
        let [header_area, body_area] =
            Layout::vertical([Constraint::Length(header_height), Constraint::Min(0)]).areas(inner);
        frame.render_widget(Paragraph::new(header), header_area);

        let visible = body_area.height;
        let max_scroll = (body.len() as u16).saturating_sub(visible);
        self.state.details_max_scroll = max_scroll;
        self.state.details_page = visible.saturating_sub(1).max(1);
        self.state.details_scroll = self.state.details_scroll.min(max_scroll);

        frame.render_widget(
            Paragraph::new(body.clone()).scroll((self.state.details_scroll, 0)),
            body_area,
        );
        if max_scroll > 0 {
            let mut scrollbar_state = ScrollbarState::new(body.len())
                .viewport_content_length(usize::from(visible))
                .position(usize::from(self.state.details_scroll));
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None),
                body_area,
                &mut scrollbar_state,
            );
        }

        Ok(())
    }

    /// Select a list row, scrolling the details pane back to the top when the row changes.
    fn select_row(&mut self, row: usize) {
        if self.state.list_state.selected() != Some(row) {
            self.state.details_scroll = 0;
        }
        self.state.list_state.select(Some(row));
    }

    /// Scroll the details pane by `delta` lines, clamped to its content.
    fn scroll_details(&mut self, delta: i32) {
        let next = i32::from(self.state.details_scroll)
            .saturating_add(delta)
            .clamp(0, i32::from(self.state.details_max_scroll));
        self.state.details_scroll = next as u16;
    }

    /// Render the active popup
    fn render_popup(&mut self, frame: &mut Frame, area: Rect, config: &Config) -> Result<()> {
        match self.state.popup_type {
            ProfilePopupType::Create => self.render_create_popup(frame, area, config),
            ProfilePopupType::Switch => self.render_switch_popup(frame, area, config),
            ProfilePopupType::Rename => self.render_rename_popup(frame, area, config),
            ProfilePopupType::Delete => self.render_delete_popup(frame, area, config),
            ProfilePopupType::None => Ok(()),
        }
    }

    /// Render create profile popup
    fn render_create_popup(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        config: &Config,
    ) -> Result<()> {
        use crate::components::Popup;

        let icons = crate::icons::Icons::from_config(config);
        let k = |a| config.keymap.get_key_display_for_action(a);
        let footer_text = format!(
            "{}: Next Field | {}: Navigate Copy From | {}: Toggle Selection | {}: Create | {}: Cancel",
            k(crate::keymap::Action::NextTab),
            config.keymap.navigation_display(),
            k(crate::keymap::Action::ToggleSelect),
            k(crate::keymap::Action::Confirm),
            k(crate::keymap::Action::Cancel)
        );

        let Some(result) = Popup::new()
            .width(60)
            .height(55)
            // Layout sums to 17+ rows for fields, plus borders/title/footer (~5).
            .min_height(22)
            .min_width(60)
            .title("Create New Profile")
            .dim_background(true)
            .footer(&footer_text)
            .render(frame, area)
        else {
            return Ok(());
        };

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),                                             // Name input
                Constraint::Length(u16::from(self.state.error_message.is_some())), // Error message
                Constraint::Length(3), // Description input
                Constraint::Length(5), // Inherits From option
                Constraint::Min(6),    // Copy from option (at least 6 lines, can grow)
                Constraint::Min(0),    // Spacer
            ])
            .split(result.content_area);

        let t = theme();
        // Store field areas for mouse click-to-focus
        self.state.create_name_area = Some(chunks[0]);
        self.state.create_description_area = Some(chunks[2]);
        self.state.create_inherits_from_area = Some(chunks[3]);
        self.state.create_copy_from_area = Some(chunks[4]);

        // Name input
        let widget = TextInputWidget::new(&self.state.create_name_input)
            .title("Profile Name")
            .placeholder("e.g., Personal-Mac, Work-Linux")
            .focused(self.state.create_focused_field == CreateField::Name);
        frame.render_text_input_widget(widget, chunks[0]);

        // Error message
        if let Some(msg) = &self.state.error_message {
            let error_para = Paragraph::new(msg.as_str())
                .style(Style::default().fg(Color::Red))
                .alignment(Alignment::Center);
            frame.render_widget(error_para, chunks[1]);
        }

        // Description input
        let widget = TextInputWidget::new(&self.state.create_description_input)
            .title("Description (optional)")
            .placeholder("e.g., Personal laptop setup")
            .focused(self.state.create_focused_field == CreateField::Description);
        frame.render_text_input_widget(widget, chunks[2]);

        // Inherits From option - show list of profiles to optionally inherit from
        {
            let is_focused = self.state.create_focused_field == CreateField::InheritsFrom;
            let is_disabled = self.state.create_copy_from.is_some();
            let border_style = if is_disabled {
                crate::utils::disabled_border_style()
            } else if is_focused {
                focused_border_style()
            } else {
                unfocused_border_style()
            };

            let title = if is_disabled {
                " Inherits From (disabled — Copy From is set) "
            } else {
                " Inherits From — live link to parent profile "
            };

            if self.state.profiles.is_empty() || is_disabled {
                let msg = if is_disabled {
                    "Disabled. Clear Copy From to use inheritance."
                } else {
                    "No profiles available to inherit from"
                };
                let para = Paragraph::new(msg)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(title)
                            .border_style(border_style),
                    )
                    .style(crate::utils::disabled_text_style())
                    .wrap(Wrap { trim: true });
                frame.render_widget(para, chunks[3]);
            } else {
                let mut items = Vec::new();

                // "None" option
                let is_none_selected = self.state.create_inherits_from.is_none();
                let none_prefix = if is_none_selected {
                    format!("{} ", icons.check())
                } else {
                    format!("{} ", icons.uncheck())
                };
                let none_style = if is_none_selected {
                    Style::default().fg(t.success)
                } else {
                    t.text_style()
                };
                items.push(ListItem::new(format!("{none_prefix}None")).style(none_style));

                for (idx, profile) in self.state.profiles.iter().enumerate() {
                    let is_selected = self.state.create_inherits_from == Some(idx);
                    let prefix = if is_selected {
                        format!("{} ", icons.check())
                    } else {
                        format!("{} ", icons.uncheck())
                    };
                    let style = if is_selected {
                        Style::default().fg(t.success)
                    } else {
                        t.text_style()
                    };
                    items.push(ListItem::new(format!("{}{}", prefix, profile.name)).style(style));
                }

                let list = List::new(items)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(title)
                            .border_type(theme().border_type(false))
                            .border_style(border_style),
                    )
                    .highlight_style(t.highlight_style())
                    .highlight_symbol(LIST_HIGHLIGHT_SYMBOL);

                let mut list_state = ListState::default();
                let ui_selected_idx = self
                    .state
                    .create_inherits_from
                    .map_or(Some(0), |i| Some(i + 1));
                list_state.select(ui_selected_idx);

                frame.render_stateful_widget(list, chunks[3], &mut list_state);
            }
        }

        // Copy from option - show list of profiles to select from
        let is_focused = self.state.create_focused_field == CreateField::CopyFrom;
        let is_disabled = self.state.create_inherits_from.is_some();
        let border_style = if is_disabled {
            crate::utils::disabled_border_style()
        } else if is_focused {
            focused_border_style()
        } else {
            unfocused_border_style()
        };

        let copy_title = if is_disabled {
            " Copy From (disabled — Inherits From is set) "
        } else {
            " Copy From — one-time file copy "
        };

        if self.state.profiles.is_empty() || is_disabled {
            let msg = if is_disabled {
                "Disabled. Clear Inherits From to copy files."
            } else {
                "No profiles available to copy from"
            };
            let copy_para = Paragraph::new(msg)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(copy_title)
                        .border_style(border_style),
                )
                .style(crate::utils::disabled_text_style())
                .wrap(Wrap { trim: true });
            frame.render_widget(copy_para, chunks[4]);
        } else {
            // Create a list with "Start Blank" first, then profiles
            let mut items = Vec::new();

            // Add "Start Blank" option at the start
            let is_start_blank_selected = self.state.create_copy_from.is_none();
            let start_blank_prefix = if is_start_blank_selected {
                format!("{} ", icons.check())
            } else {
                format!("{} ", icons.uncheck())
            };
            let start_blank_style = if is_start_blank_selected {
                Style::default().fg(t.success)
            } else {
                t.text_style()
            };
            items.push(
                ListItem::new(format!("{start_blank_prefix}Start Blank")).style(start_blank_style),
            );

            // Add profiles (offset by 1 because "Start Blank" is at index 0)
            for (idx, profile) in self.state.profiles.iter().enumerate() {
                let is_selected = self.state.create_copy_from == Some(idx);
                let prefix = if is_selected {
                    format!("{} ", icons.check())
                } else {
                    format!("{} ", icons.uncheck())
                };
                let style = if is_selected {
                    Style::default().fg(t.success)
                } else {
                    t.text_style()
                };
                let file_count = profile.synced_files.len();
                let file_text = if file_count == 0 {
                    " (no files)".to_string()
                } else if file_count == 1 {
                    " (1 file)".to_string()
                } else {
                    format!(" ({file_count} files)")
                };
                let text = format!("{}{}{}", prefix, profile.name, file_text);
                items.push(ListItem::new(text).style(style));
            }

            let list = List::new(items)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(copy_title)
                        .border_type(theme().border_type(false))
                        .border_style(border_style),
                )
                .highlight_style(t.highlight_style())
                .highlight_symbol(LIST_HIGHLIGHT_SYMBOL);

            // Create a temporary list state for rendering
            // Index 0 = "Start Blank" (None), Index 1+ = profile at (idx - 1)
            let mut list_state = ListState::default();
            let ui_selected_idx = if let Some(profile_idx) = self.state.create_copy_from {
                Some(profile_idx + 1) // Offset by 1 because "Start Blank" is at 0
            } else {
                Some(0) // "Start Blank" is selected
            };
            list_state.select(ui_selected_idx);

            // Calculate if we need a scrollbar (if items exceed visible area)
            let visible_height = chunks[4].height.saturating_sub(2); // Subtract borders
            let total_items = (self.state.profiles.len() + 1) as u16; // +1 for "Start Blank"
            let needs_scrollbar = total_items > visible_height;

            // Render the list
            frame.render_stateful_widget(list, chunks[4], &mut list_state);

            // Render scrollbar if needed
            if needs_scrollbar {
                use ratatui::widgets::ScrollbarState;

                let selected_pos = list_state.selected().unwrap_or(0);
                let mut scrollbar_state =
                    ScrollbarState::new(total_items as usize).position(selected_pos);

                let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(Some("↑"))
                    .end_symbol(Some("↓"));

                frame.render_stateful_widget(scrollbar, chunks[4], &mut scrollbar_state);
            }
        }

        Ok(())
    }

    /// Render switch profile confirmation popup
    fn render_switch_popup(&self, frame: &mut Frame, area: Rect, config: &Config) -> Result<()> {
        use crate::widgets::{Dialog, DialogVariant};

        let selected_idx = self.state.list_state.selected();
        let current_profile = self
            .state
            .profiles
            .iter()
            .find(|p| p.name == config.active_profile);
        let target_profile = selected_idx.and_then(|idx| self.state.profiles.get(idx));

        let (title, content) =
            if let (Some(current), Some(target)) = (current_profile, target_profile) {
                (
                    "Switch Profile",
                    format!(
                        "Current: {} ({} files)\n\
                    Target: {} ({} files)\n\n\
                    This will:\n\
                    • Remove symlinks for current profile\n\
                    • Create symlinks for target profile\n\
                    • Backup existing files (if backups are enabled)\n\n\
                    Continue?",
                        current.name,
                        current.synced_files.len(),
                        target.name,
                        target.synced_files.len()
                    ),
                )
            } else {
                ("Error", "Invalid profile selection".to_string())
            };

        let k = |a| config.keymap.get_key_display_for_action(a);
        let footer_text = format!(
            "{}: Confirm | {}: Cancel",
            k(crate::keymap::Action::Confirm),
            k(crate::keymap::Action::Quit)
        );

        let dialog = Dialog::new(title, &content)
            .height(40)
            .variant(if title == "Error" {
                DialogVariant::Error
            } else {
                DialogVariant::Default
            })
            .footer(&footer_text);
        frame.render_widget(dialog, area);

        Ok(())
    }

    /// Render rename profile popup
    fn render_rename_popup(&self, frame: &mut Frame, area: Rect, config: &Config) -> Result<()> {
        use crate::components::Popup;

        let selected_idx = self.state.list_state.selected();
        let profile_name = selected_idx
            .and_then(|idx| self.state.profiles.get(idx))
            .map_or("Profile", |p| p.name.as_str());

        let k = |a| config.keymap.get_key_display_for_action(a);
        let footer_text = format!(
            "{}: Confirm Rename | {}: Cancel",
            k(crate::keymap::Action::Confirm),
            k(crate::keymap::Action::Cancel)
        );

        let Some(result) = Popup::new()
            .width(60)
            .height(35)
            // 3 (input) + 1 (err) + borders/title/footer (~5) = 9.
            .min_height(9)
            .min_width(50)
            .title(format!("Rename Profile: {profile_name}"))
            .dim_background(true)
            .footer(&footer_text)
            .render(frame, area)
        else {
            return Ok(());
        };

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),                                             // Input
                Constraint::Length(u16::from(self.state.error_message.is_some())), // Error message
                Constraint::Min(0),                                                // Spacer
            ])
            .split(result.content_area);

        // Name input
        let widget = TextInputWidget::new(&self.state.rename_input)
            .title("New Name")
            .placeholder("Enter new profile name")
            .focused(true);
        frame.render_text_input_widget(widget, chunks[0]);

        // Error message
        if let Some(msg) = &self.state.error_message {
            let error_para = Paragraph::new(msg.as_str())
                .style(Style::default().fg(Color::Red))
                .alignment(Alignment::Center);
            frame.render_widget(error_para, chunks[1]);
        }

        Ok(())
    }

    /// Render delete profile confirmation popup
    fn render_delete_popup(&self, frame: &mut Frame, area: Rect, config: &Config) -> Result<()> {
        use crate::widgets::{Dialog, DialogVariant};

        let icons = crate::icons::Icons::from_config(config);
        let selected_idx = self.state.list_state.selected();
        let profile = selected_idx.and_then(|idx| self.state.profiles.get(idx));
        let active_profile = &config.active_profile;
        let is_active = profile.is_some_and(|p| p.name == *active_profile);

        let (title, content, variant) = if let Some(p) = profile {
            if is_active {
                (
                    "Cannot Delete Active Profile",
                    format!(
                        "{} WARNING: Cannot Delete Active Profile\n\n\
                        Profile '{}' is currently active.\n\
                        Please switch to another profile first.",
                        icons.warning(),
                        p.name
                    ),
                    DialogVariant::Error,
                )
            } else {
                (
                    "Delete Profile",
                    format!(
                        "{} WARNING: Delete Profile\n\n\
                        This will permanently delete:\n\
                        • Profile '{}'\n\
                        • All {} synced files in the repo\n\
                        • Profile folder: ~/.config/dotstate/storage/{}/\n\n\
                        Type the profile name below to confirm:",
                        icons.warning(),
                        p.name,
                        p.synced_files.len(),
                        p.name
                    ),
                    DialogVariant::Warning,
                )
            }
        } else {
            (
                "Error",
                "Invalid profile selection".to_string(),
                DialogVariant::Error,
            )
        };

        let k = |a| config.keymap.get_key_display_for_action(a);
        let footer_text = if is_active {
            format!("{}: Close", k(crate::keymap::Action::Confirm))
        } else {
            format!("{}: Cancel", k(crate::keymap::Action::Quit))
        };

        let dialog_height = 30;
        let dialog = Dialog::new(title, &content)
            .height(dialog_height)
            .variant(variant)
            .footer(&footer_text);
        frame.render_widget(dialog, area);

        // For non-active profiles, render confirmation input below the dialog
        if let Some(p) = profile {
            if !is_active {
                // Calculate dialog position to match Dialog's internal calculation
                let dialog_height =
                    (f32::from(area.height) * (f32::from(dialog_height) / 100.0)) as u16;
                let dialog_y = area.y + (area.height.saturating_sub(dialog_height)) / 2;
                let input_y = dialog_y + dialog_height + 2; // 2 lines spacing

                if input_y + 3 <= area.height {
                    // Center a 50-char wide input, matching dialog width approximately
                    let input_width = 60.min(area.width);
                    let input_x = area.x + (area.width.saturating_sub(input_width)) / 2;
                    let input_area = Rect::new(input_x, input_y, input_width, 3);

                    let widget = TextInputWidget::new(&self.state.delete_confirm_input)
                        .title("Type profile name to confirm")
                        .placeholder(&p.name)
                        .focused(true);
                    frame.render_text_input_widget(widget, input_area);
                }
            }
        }

        Ok(())
    }
}

impl Screen for ManageProfilesScreen {
    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &RenderContext) -> Result<()> {
        // Clear the entire area first
        frame.render_widget(Clear, area);

        // Background - use Reset to inherit terminal's native background
        let t = theme();
        let background = Block::default().style(t.background_style());
        frame.render_widget(background, area);

        // Layout: Header, Content (split), Footer
        let (header_chunk, content_chunk, footer_chunk) = create_standard_layout(area, 5, 3);

        // Header
        let _ = Header::render(
            frame,
            header_chunk,
            "DotState - Manage Profiles",
            "Manage different profiles for different machines. Each profile has its own set of synced dotfiles."
        )?;

        // Split content: Left (profiles list), Right (profile details)
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
            .split(content_chunk);
        let left_chunk = chunks[0];
        let right_chunk = chunks[1];

        // Always render main content first
        // Left: Profiles list
        self.render_profiles_list(frame, left_chunk, ctx.config)?;

        // Right: Profile details
        self.render_profile_details(frame, right_chunk, ctx.config)?;

        // Page footer — always render. When a popup is active the popup's
        // dim_background overlay dims the footer in place, leaving the page
        // hotkeys visible-but-receded behind the modal.
        let k = |a| ctx.config.keymap.get_key_display_for_action(a);
        let footer_text = format!(
            "{}: Navigate | {}/{}: Scroll Files | {}: Switch Profile | {}: Create | {}: Rename | {}: Delete | {}: Back",
            ctx.config.keymap.navigation_display(),
            k(crate::keymap::Action::PageUp),
            k(crate::keymap::Action::PageDown),
            k(crate::keymap::Action::Confirm),
            k(crate::keymap::Action::Create),
            k(crate::keymap::Action::Edit),
            k(crate::keymap::Action::Delete),
            k(crate::keymap::Action::Cancel)
        );
        Footer::render(frame, footer_chunk, &footer_text)?;

        // Render popups on top of the content (not instead of it)
        if self.state.popup_type != ProfilePopupType::None {
            self.render_popup(frame, area, ctx.config)?;
        }

        Ok(())
    }

    fn handle_event(&mut self, event: Event, ctx: &ScreenContext) -> Result<ScreenAction> {
        // Handle popup events first
        if self.state.popup_type != ProfilePopupType::None {
            match event {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let action = self.get_action(key.code, key.modifiers, &ctx.config.keymap);

                    match self.state.popup_type {
                        ProfilePopupType::Create => {
                            // For plain character keys, ALWAYS insert the character first
                            // This ensures vim bindings like h/l don't interfere with typing
                            if let KeyCode::Char(c) = key.code {
                                if !key.modifiers.intersects(
                                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                                ) {
                                    match self.state.create_focused_field {
                                        CreateField::Name => {
                                            self.state.create_name_input.insert_char(c);
                                        }
                                        CreateField::Description => {
                                            self.state.create_description_input.insert_char(c);
                                        }
                                        _ => {}
                                    }
                                    return Ok(ScreenAction::Refresh);
                                }
                            }

                            // Handle actions for non-character keys (arrows, Tab, Esc, etc.)
                            if let Some(action) = action {
                                match action {
                                    Action::Cancel => {
                                        self.state.popup_type = ProfilePopupType::None;
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::NextTab => {
                                        let inherits_disabled =
                                            self.state.create_copy_from.is_some();
                                        let copy_disabled =
                                            self.state.create_inherits_from.is_some();
                                        self.state.create_focused_field = match self
                                            .state
                                            .create_focused_field
                                        {
                                            CreateField::Name => CreateField::Description,
                                            CreateField::Description if inherits_disabled => {
                                                CreateField::CopyFrom
                                            }
                                            CreateField::Description => CreateField::InheritsFrom,
                                            CreateField::InheritsFrom if copy_disabled => {
                                                CreateField::Name
                                            }
                                            CreateField::InheritsFrom => CreateField::CopyFrom,
                                            CreateField::CopyFrom => CreateField::Name,
                                        };
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::PrevTab => {
                                        let inherits_disabled =
                                            self.state.create_copy_from.is_some();
                                        let copy_disabled =
                                            self.state.create_inherits_from.is_some();
                                        self.state.create_focused_field = match self
                                            .state
                                            .create_focused_field
                                        {
                                            CreateField::Name if copy_disabled => {
                                                CreateField::InheritsFrom
                                            }
                                            CreateField::Name => CreateField::CopyFrom,
                                            CreateField::Description => CreateField::Name,
                                            CreateField::InheritsFrom => CreateField::Description,
                                            CreateField::CopyFrom if inherits_disabled => {
                                                CreateField::Description
                                            }
                                            CreateField::CopyFrom => CreateField::InheritsFrom,
                                        };
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Confirm => {
                                        if !self.state.create_name_input.text().is_empty() {
                                            let name =
                                                self.state.create_name_input.text().to_string();

                                            // Validate reserved name
                                            if name.eq_ignore_ascii_case("common") {
                                                self.state.error_message =
                                                    Some("Name 'common' is reserved".to_string());
                                                return Ok(ScreenAction::Refresh);
                                            }

                                            let description = if self
                                                .state
                                                .create_description_input
                                                .text()
                                                .is_empty()
                                            {
                                                None
                                            } else {
                                                Some(
                                                    self.state
                                                        .create_description_input
                                                        .text()
                                                        .to_string(),
                                                )
                                            };
                                            let inherits =
                                                self.state.create_inherits_from.and_then(|idx| {
                                                    self.state
                                                        .profiles
                                                        .get(idx)
                                                        .map(|p| p.name.clone())
                                                });
                                            // Resolve the copy source to a name here: the
                                            // picker indexes the tree-ordered list, which is
                                            // not the manifest order the service used to read.
                                            let copy_from =
                                                self.state.create_copy_from.and_then(|idx| {
                                                    self.state
                                                        .profiles
                                                        .get(idx)
                                                        .map(|p| p.name.clone())
                                                });

                                            // Reset state
                                            self.state.popup_type = ProfilePopupType::None;
                                            self.state.create_name_input.clear();
                                            self.state.create_description_input.clear();
                                            self.state.create_inherits_from = None;
                                            self.state.create_focused_field = CreateField::Name;
                                            self.state.error_message = None;

                                            return Ok(ScreenAction::CreateProfile {
                                                name,
                                                description,
                                                inherits,
                                                copy_from,
                                            });
                                        }
                                        return Ok(ScreenAction::None);
                                    }
                                    _ => {}
                                }
                            }

                            // Handle text input and specific navigation
                            match action {
                                Some(Action::MoveUp) => {
                                    if self.state.create_focused_field == CreateField::InheritsFrom
                                    {
                                        let current =
                                            self.state.create_inherits_from.map_or(0, |i| i + 1);
                                        if current > 0 {
                                            let new_val = current - 1;
                                            self.state.create_inherits_from = if new_val == 0 {
                                                None
                                            } else {
                                                Some(new_val - 1)
                                            };
                                            // Clear copy_from when inherits is set
                                            if self.state.create_inherits_from.is_some() {
                                                self.state.create_copy_from = None;
                                            }
                                            return Ok(ScreenAction::Refresh);
                                        }
                                    } else if self.state.create_focused_field
                                        == CreateField::CopyFrom
                                    {
                                        let current =
                                            self.state.create_copy_from.map_or(0, |i| i + 1);
                                        if current > 0 {
                                            let new_val = current - 1;
                                            self.state.create_copy_from = if new_val == 0 {
                                                None
                                            } else {
                                                Some(new_val - 1)
                                            };
                                            // Clear inherits when copy_from is set
                                            if self.state.create_copy_from.is_some() {
                                                self.state.create_inherits_from = None;
                                            }
                                            return Ok(ScreenAction::Refresh);
                                        }
                                    }
                                }
                                Some(Action::MoveDown) => {
                                    if self.state.create_focused_field == CreateField::InheritsFrom
                                    {
                                        let profiles = &self.state.profiles;
                                        let total = profiles.len() + 1; // +1 for "None"
                                        let current =
                                            self.state.create_inherits_from.map_or(0, |i| i + 1);
                                        if current < total - 1 {
                                            let new_val = current + 1;
                                            self.state.create_inherits_from = Some(new_val - 1);
                                            // Clear copy_from when inherits is set
                                            self.state.create_copy_from = None;
                                            return Ok(ScreenAction::Refresh);
                                        }
                                    } else if self.state.create_focused_field
                                        == CreateField::CopyFrom
                                    {
                                        let profiles = &self.state.profiles;
                                        let total = profiles.len() + 1; // +1 for "Blank"
                                        let current =
                                            self.state.create_copy_from.map_or(0, |i| i + 1);
                                        if current < total - 1 {
                                            let new_val = current + 1;
                                            self.state.create_copy_from = Some(new_val - 1);
                                            // Clear inherits when copy_from is set
                                            self.state.create_inherits_from = None;
                                            return Ok(ScreenAction::Refresh);
                                        }
                                    }
                                }
                                _ => {
                                    if let Some(act) = action {
                                        match act {
                                            Action::MoveLeft => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.move_left();
                                                    }
                                                    CreateField::Description => self
                                                        .state
                                                        .create_description_input
                                                        .move_left(),
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            Action::MoveRight => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.move_right();
                                                    }
                                                    CreateField::Description => self
                                                        .state
                                                        .create_description_input
                                                        .move_right(),
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            Action::Home => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.move_home();
                                                    }
                                                    CreateField::Description => self
                                                        .state
                                                        .create_description_input
                                                        .move_home(),
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            Action::End => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.move_end();
                                                    }
                                                    CreateField::Description => self
                                                        .state
                                                        .create_description_input
                                                        .move_end(),
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            Action::Backspace => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.backspace();
                                                    }
                                                    CreateField::Description => self
                                                        .state
                                                        .create_description_input
                                                        .backspace(),
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            Action::DeleteChar => {
                                                match self.state.create_focused_field {
                                                    CreateField::Name => {
                                                        self.state.create_name_input.delete();
                                                    }
                                                    CreateField::Description => {
                                                        self.state
                                                            .create_description_input
                                                            .delete();
                                                    }
                                                    _ => {}
                                                }
                                                return Ok(ScreenAction::Refresh);
                                            }
                                            _ => {}
                                        }
                                    }

                                    // Char input
                                    if let KeyCode::Char(c) = key.code {
                                        if !key.modifiers.intersects(
                                            KeyModifiers::CONTROL
                                                | KeyModifiers::ALT
                                                | KeyModifiers::SUPER,
                                        ) {
                                            match self.state.create_focused_field {
                                                CreateField::Name => {
                                                    self.state.create_name_input.insert_char(c);
                                                }
                                                CreateField::Description => {
                                                    self.state
                                                        .create_description_input
                                                        .insert_char(c);
                                                }
                                                _ => {}
                                            }
                                            return Ok(ScreenAction::Refresh);
                                        }
                                    }
                                }
                            }
                        }
                        ProfilePopupType::Rename => {
                            // For plain character keys, ALWAYS insert the character first
                            // This ensures vim bindings like h/l don't interfere with typing
                            if let KeyCode::Char(c) = key.code {
                                if !key.modifiers.intersects(
                                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                                ) {
                                    self.state.rename_input.insert_char(c);
                                    return Ok(ScreenAction::Refresh);
                                }
                            }

                            // Handle actions for non-character keys (arrows, Tab, Esc, etc.)
                            if let Some(action) = action {
                                match action {
                                    Action::Cancel => {
                                        self.state.popup_type = ProfilePopupType::None;
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Confirm => {
                                        if !self.state.rename_input.text().is_empty() {
                                            let new_name =
                                                self.state.rename_input.text().to_string();

                                            // Validate reserved name
                                            if new_name.eq_ignore_ascii_case("common") {
                                                self.state.error_message =
                                                    Some("Name 'common' is reserved".to_string());
                                                return Ok(ScreenAction::Refresh);
                                            }

                                            if let Some(idx) = self.state.list_state.selected() {
                                                let profiles = &self.state.profiles;
                                                if let Some(profile) = profiles.get(idx) {
                                                    let old_name = profile.name.clone();
                                                    self.state.popup_type = ProfilePopupType::None;
                                                    self.state.rename_input.clear();
                                                    self.state.error_message = None;
                                                    return Ok(ScreenAction::RenameProfile {
                                                        old_name,
                                                        new_name,
                                                    });
                                                }
                                            }
                                        }
                                        return Ok(ScreenAction::None);
                                    }
                                    Action::Backspace => {
                                        self.state.rename_input.backspace();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::DeleteChar => {
                                        self.state.rename_input.delete();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::MoveLeft => {
                                        self.state.rename_input.move_left();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::MoveRight => {
                                        self.state.rename_input.move_right();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Home => {
                                        self.state.rename_input.move_home();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::End => {
                                        self.state.rename_input.move_end();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        ProfilePopupType::Delete => {
                            // For plain character keys, ALWAYS insert the character first
                            // This ensures vim bindings like h/l don't interfere with typing
                            if let KeyCode::Char(c) = key.code {
                                if !key.modifiers.intersects(
                                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                                ) {
                                    self.state.delete_confirm_input.insert_char(c);
                                    return Ok(ScreenAction::Refresh);
                                }
                            }

                            // Handle actions for non-character keys (arrows, Tab, Esc, etc.)
                            if let Some(action) = action {
                                match action {
                                    Action::Cancel => {
                                        self.state.popup_type = ProfilePopupType::None;
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Confirm => {
                                        if let Some(idx) = self.state.list_state.selected() {
                                            let profiles = &self.state.profiles;
                                            if let Some(profile) = profiles.get(idx) {
                                                if self.state.delete_confirm_input.text()
                                                    == profile.name
                                                {
                                                    let name = profile.name.clone();
                                                    self.state.popup_type = ProfilePopupType::None;
                                                    self.state.delete_confirm_input.clear();
                                                    return Ok(ScreenAction::DeleteProfile {
                                                        name,
                                                    });
                                                }
                                            }
                                        }
                                        // If input doesn't match or whatever, maybe shake or just do nothing?
                                        // Original just did nothing.
                                        return Ok(ScreenAction::None);
                                    }
                                    Action::Backspace => {
                                        self.state.delete_confirm_input.backspace();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::DeleteChar => {
                                        self.state.delete_confirm_input.delete();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::MoveLeft => {
                                        self.state.delete_confirm_input.move_left();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::MoveRight => {
                                        self.state.delete_confirm_input.move_right();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Home => {
                                        self.state.delete_confirm_input.move_home();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::End => {
                                        self.state.delete_confirm_input.move_end();
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    _ => {}
                                }
                            }
                            if let KeyCode::Char(c) = key.code {
                                if !key.modifiers.intersects(
                                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                                ) {
                                    self.state.delete_confirm_input.insert_char(c);
                                    return Ok(ScreenAction::Refresh);
                                }
                            }
                        }
                        ProfilePopupType::Switch => {
                            if let Some(action) = action {
                                match action {
                                    Action::Cancel => {
                                        self.state.popup_type = ProfilePopupType::None;
                                        return Ok(ScreenAction::Refresh);
                                    }
                                    Action::Confirm => {
                                        if let Some(idx) = self.state.list_state.selected() {
                                            let profiles = &self.state.profiles;
                                            if let Some(profile) = profiles.get(idx) {
                                                let name = profile.name.clone();
                                                self.state.popup_type = ProfilePopupType::None;
                                                return Ok(ScreenAction::SwitchProfile { name });
                                            }
                                        }
                                        return Ok(ScreenAction::None);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        ProfilePopupType::None => {} // Should not be reachable inside this match
                    }
                    return Ok(ScreenAction::None);
                }
                Event::Mouse(mouse) => {
                    return Ok(self.handle_mouse_event(mouse, ctx.config));
                }
                _ => return Ok(ScreenAction::None),
            }
        }

        // Main screen events
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let action = self.get_action(key.code, key.modifiers, &ctx.config.keymap);
                if let Some(action) = action {
                    match action {
                        Action::Cancel => return Ok(ScreenAction::Navigate(ScreenId::MainMenu)),
                        Action::MoveUp => {
                            let selected = self.state.list_state.selected().unwrap_or(0);
                            let new_selected = if selected > 0 { selected - 1 } else { selected };
                            self.select_row(new_selected);
                            return Ok(ScreenAction::Refresh);
                        }
                        Action::PageUp => {
                            self.scroll_details(-i32::from(self.state.details_page));
                            return Ok(ScreenAction::Refresh);
                        }
                        Action::PageDown => {
                            self.scroll_details(i32::from(self.state.details_page));
                            return Ok(ScreenAction::Refresh);
                        }
                        Action::MoveDown => {
                            let profiles = &self.state.profiles;
                            let selected = self.state.list_state.selected().unwrap_or(0);
                            let new_selected =
                                if !profiles.is_empty() && selected < profiles.len() - 1 {
                                    selected + 1
                                } else {
                                    selected
                                };
                            self.select_row(new_selected);
                            return Ok(ScreenAction::Refresh);
                        }
                        Action::Create => {
                            self.state.popup_type = ProfilePopupType::Create;
                            self.state.create_name_input.clear();
                            self.state.create_description_input.clear();
                            self.state.create_focused_field = CreateField::Name;
                            self.state.create_copy_from = None;
                            return Ok(ScreenAction::Refresh);
                        }
                        Action::Edit => {
                            // Rename
                            if let Some(idx) = self.state.list_state.selected() {
                                let profiles = &self.state.profiles;
                                if let Some(profile) = profiles.get(idx) {
                                    self.state.popup_type = ProfilePopupType::Rename;
                                    self.state.rename_input =
                                        crate::utils::TextInput::with_text(&profile.name);
                                    return Ok(ScreenAction::Refresh);
                                }
                            }
                        }
                        Action::Delete => {
                            if let Some(idx) = self.state.list_state.selected() {
                                let profiles = &self.state.profiles;
                                if profiles.get(idx).is_some() {
                                    self.state.popup_type = ProfilePopupType::Delete;
                                    self.state.delete_confirm_input.clear();
                                    return Ok(ScreenAction::Refresh);
                                }
                            }
                        }
                        Action::Confirm => {
                            // Switch or just select?
                            // Navigation implies Confirm usually acts as "Action on current item"
                            // For profiles, that's likely "Switch to this profile" or "Show details" -> but details are side-by-side
                            // Original code (footer): "Switch Profile"
                            // So Confirm -> Switch Popup

                            self.state.popup_type = ProfilePopupType::Switch;
                            return Ok(ScreenAction::Refresh);
                        }
                        _ => {}
                    }
                }
            }
            Event::Mouse(mouse) => {
                return Ok(self.handle_mouse_event(mouse, ctx.config));
            }
            _ => {}
        }

        Ok(ScreenAction::None)
    }

    fn is_input_focused(&self) -> bool {
        // Check if we're in a popup with text input fields
        match self.state.popup_type {
            ProfilePopupType::Create => {
                // Return true if Name or Description field is focused (these are text inputs)
                matches!(
                    self.state.create_focused_field,
                    CreateField::Name | CreateField::Description
                )
            }
            ProfilePopupType::Rename => {
                // Rename popup has a text input
                true
            }
            ProfilePopupType::Delete => {
                // Delete popup has a text input for confirmation
                true
            }
            ProfilePopupType::Switch | ProfilePopupType::None => false,
        }
    }
}

/// "1 file" / "N files".
fn files_label(count: usize) -> String {
    if count == 1 {
        "1 file".to_string()
    } else {
        format!("{count} files")
    }
}

/// Cut `text` to at most `width` characters, ending with `…` when it was shortened.
fn truncate_to(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::{ProfileInfo, ResolvedFile};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn info(name: &str, inherits: Option<&str>, own: &[&str]) -> ProfileInfo {
        ProfileInfo {
            name: name.to_string(),
            description: None,
            synced_files: own.iter().map(ToString::to_string).collect(),
            packages: Vec::new(),
            inherits: inherits.map(str::to_string),
        }
    }

    fn resolved(entries: &[(&str, &str)]) -> Vec<ResolvedFile> {
        entries
            .iter()
            .map(|(path, source)| ResolvedFile {
                relative_path: (*path).to_string(),
                source_profile: (*source).to_string(),
            })
            .collect()
    }

    /// A screen with `macos > macbook-pro > air` and `linux > server`, built without touching disk.
    fn screen() -> ManageProfilesScreen {
        let profiles = vec![
            info("macos", None, &[".zprofile", ".zshrc.d/30-macos.zsh"]),
            info("macbook-pro", Some("macos"), &[".claude/pro.md"]),
            info("air", Some("macbook-pro"), &[".zshrc.d/90-palette.zsh"]),
            info("linux", None, &[".bashrc"]),
            info("server", Some("linux"), &[]),
        ];
        let tree = profile_tree(&profiles);
        let mut screen = ManageProfilesScreen::new();
        screen.state.profiles = tree.iter().map(|r| profiles[r.index].clone()).collect();
        screen.state.tree = tree
            .into_iter()
            .enumerate()
            .map(|(row, mut r)| {
                r.index = row;
                r
            })
            .collect();
        screen.state.resolved_files.insert(
            "air".to_string(),
            resolved(&[
                (".a", "common"),
                (".b", "common"),
                (".zprofile", "macos"),
                (".claude/pro.md", "macbook-pro"),
                (".zshrc.d/90-palette.zsh", "air"),
            ]),
        );
        screen.state.list_state.select(Some(0));
        screen
    }

    fn draw(
        screen: &mut ManageProfilesScreen,
        width: u16,
        height: u16,
        f: impl FnOnce(&mut ManageProfilesScreen, &mut Frame, Rect, &Config),
    ) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let config = Config {
            active_profile: "air".to_string(),
            ..Config::default()
        };
        terminal
            .draw(|frame| {
                let area = frame.area();
                f(screen, frame, area, &config);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn select(screen: &mut ManageProfilesScreen, name: &str) {
        let row = screen
            .state
            .profiles
            .iter()
            .position(|p| p.name == name)
            .unwrap();
        screen.select_row(row);
    }

    #[test]
    fn list_is_a_tree_without_common_and_without_the_inherits_arrow() {
        let mut screen = screen();
        let lines = draw(&mut screen, 60, 10, |s, f, a, c| {
            s.render_profiles_list(f, a, c).unwrap();
        });
        let text = lines.join("\n");
        // Order: roots sorted, children nested below their parent, to any depth.
        let rows: Vec<&str> = lines[1..=5].iter().map(String::as_str).collect();
        assert!(rows[0].contains("linux"), "{text}");
        assert!(rows[1].contains("└─ server"), "{text}");
        assert!(rows[2].contains("macos"), "{text}");
        assert!(rows[3].contains("└─ macbook-pro"), "{text}");
        assert!(rows[4].contains("   └─ air"), "{text}");
        // `common` is not a row, and there is no inherits arrow or cursor glyph.
        assert!(!text.contains("common"), "{text}");
        assert!(!text.contains('↑') && !text.contains('\u{f062}'), "{text}");
        assert!(!text.contains('»'), "{text}");
        // Own versus total file counts, from the resolved view.
        assert!(rows[4].contains("5 files, 1 own"), "{text}");
    }

    #[test]
    fn details_group_files_by_layer_in_inheritance_order() {
        let mut screen = screen();
        select(&mut screen, "air");
        let lines = draw(&mut screen, 70, 30, |s, f, a, c| {
            s.render_profile_details(f, a, c).unwrap();
        });
        let text = lines.join("\n");
        let pos = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle:?} in:\n{text}"))
        };
        assert!(text.contains("Inherits: macos › macbook-pro"), "{text}");
        assert!(text.contains("5 files synced"), "{text}");
        // common, then each ancestor root-first, then own.
        assert!(pos("common") < pos("macos  1"), "{text}");
        assert!(pos("macos  1") < pos("macbook-pro  1"), "{text}");
        assert!(pos("macbook-pro  1") < pos("own  1"), "{text}");
        assert!(pos(".zprofile") > pos("macos  1"), "{text}");
        assert!(pos(".claude/pro.md") > pos("macbook-pro  1"), "{text}");
    }

    #[test]
    fn details_scroll_reveals_every_file_past_the_old_ten_line_cap() {
        let mut screen = screen();
        let many: Vec<(String, &str)> = (0..60)
            .map(|i| (format!(".file{i:02}"), "common"))
            .collect();
        let entries: Vec<(&str, &str)> = many.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        screen
            .state
            .resolved_files
            .insert("air".to_string(), resolved(&entries));
        select(&mut screen, "air");

        let render = |screen: &mut ManageProfilesScreen| {
            draw(screen, 70, 20, |s, f, a, c| {
                s.render_profile_details(f, a, c).unwrap();
            })
            .join("\n")
        };
        let top = render(&mut screen);
        assert!(top.contains(".file00") && !top.contains(".file59"), "{top}");
        assert!(screen.state.details_max_scroll > 0);

        // Page down until the end: the last file becomes visible and the offset stops at the max.
        for _ in 0..20 {
            screen.scroll_details(i32::from(screen.state.details_page));
            render(&mut screen);
        }
        let bottom = render(&mut screen);
        assert!(bottom.contains(".file59"), "{bottom}");
        assert_eq!(screen.state.details_scroll, screen.state.details_max_scroll);

        // Changing the selected profile starts the details pane at the top again.
        select(&mut screen, "macos");
        assert_eq!(screen.state.details_scroll, 0);
    }

    #[test]
    fn long_paths_are_truncated_not_wrapped() {
        assert_eq!(truncate_to("abcdef", 6), "abcdef");
        assert_eq!(truncate_to("abcdefg", 6), "abcde…");
        assert_eq!(truncate_to("é̀é", 2).chars().count(), 2);
    }
}
