//! One summon's state, across every display's panel: which panel is active,
//! the drag's lock to its display, and each panel's selection. No window and
//! no GPUI: the panels' views read it and feed it pointer events, the
//! controller feeds it keys, and tests drive it directly.
//!
//! The rules are Orthant's, split between `lib/overlay/grid_overlay.dart`
//! (`GridOverlayState`: a panel's selection, its pointer handlers, its layout)
//! and `macos/Runner/OverlayPanelSet.swift` with its Windows twin
//! `windows/runner/windows_overlay_set.cpp` (the session: `activePanel`,
//! `pressLockedPanel`, `becameActive`, and which panel a commit may come from).
//!
//! Units: a display's `frame` is its visible frame (macOS) or work area
//! (Windows) in global placement space, points on macOS and physical pixels on
//! Windows. A panel's own coordinates ("local") are its logical pixels:
//! `frame / scale`, where `scale` is 1 on macOS and the monitor's DPI scale on
//! Windows (`GridOverlay.scale`).

use crate::geometry::{DEFAULT_GRID_COLS, DEFAULT_GRID_ROWS, WinRect, grid_cells_size_for};
use crate::languages::Lang;
use crate::selection::{
    Cell, CellBlock, GridDirection, block_from, move_selection_for, point_to_cell,
    preview_to_local, target_rect,
};
use crate::strings::Strings;

/// A summon and its eventual placement share one identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The platform's display id: `NSScreenNumber` on macOS, the number in the
/// monitor's GDI device name on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DisplayId(pub u32);

impl std::fmt::Display for DisplayId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// One display a session covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: DisplayId,
    /// The visible frame or work area, in global placement units.
    pub frame: WinRect,
    /// Global placement units per panel logical pixel (`GridOverlay.scale`).
    pub scale: f64,
}

/// Why a session ended: the `<reason>` of `overlay dismissed (<reason>)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DismissReason {
    /// The Esc grab.
    Esc,
    /// A press outside every panel (macOS's event monitors; on Windows the
    /// foreground leaving for another app or the shell).
    ClickAway,
    /// A selection was placed (a release, or the place key).
    Committed,
    /// The displays changed under the session (`screensChanged`).
    DisplaysChanged,
    /// A press on a panel outside its card: Orthant's `hide` message
    /// (`_onPointerDown` calls `onCancel`).
    Hide,
    /// The selected placement is unsupported.
    Unsupported,
}

impl DismissReason {
    pub fn label(self) -> &'static str {
        match self {
            DismissReason::Esc => "esc",
            DismissReason::ClickAway => "click-away",
            DismissReason::Committed => "commit",
            DismissReason::DisplaysChanged => "displays",
            DismissReason::Hide => "hide",
            DismissReason::Unsupported => "unsupported",
        }
    }
}

/// What a press on a panel did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressOutcome {
    /// A primary press on a cell: a selection began, locked to this display.
    Begin,
    /// Nothing: a press on the card's chrome (the chip, the padding), a
    /// secondary button, or a panel that is not the active one.
    Ignored,
    /// A press on the panel outside its card: the session should end
    /// (`DismissReason::Hide`).
    Cancel,
}

/// A placement: the block and where a window covering it lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Commit {
    pub block: CellBlock,
    /// Global placement units, as `targetRect` gives it.
    pub rect: WinRect,
    /// The display whose panel the block was chosen on.
    pub display: DisplayId,
}

/// Panel chrome, in points (`grid_overlay.dart:115-117`).
pub const PANEL_PADDING: f64 = 9.0;
pub const CHIP_ROW_HEIGHT: f64 = 16.0;
pub const CHIP_GAP: f64 = 8.0;
/// The save hint sits this far under the card, this tall (`grid_overlay.dart:510`).
pub const HINT_OFFSET: f64 = 7.0;
pub const HINT_HEIGHT: f64 = 14.0;

/// One panel's layout, in its local logical pixels. The card, chip and cells
/// come from the same three constants, as in Orthant, so what is drawn and
/// what is hit-tested cannot drift apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The panel's own size (`_localSize`, `grid_overlay.dart:161`).
    pub size: (f64, f64),
    /// The rounded card: background, chip and cells (`_panelRect`, :172).
    pub card: WinRect,
    /// The app-name chip (`_chipRect`, :182).
    pub chip: WinRect,
    /// The cell area, the one rect hit-testing and painting share (`_cellsRect`, :193).
    pub cells: WinRect,
    /// The save hint's line, under the card (:510).
    pub hint: WinRect,
}

impl Layout {
    pub fn for_display(display: &DisplayInfo, rows: u32) -> Layout {
        Self::with_text(display, rows, 1.0)
    }

    pub fn with_text(display: &DisplayInfo, rows: u32, text_scale: f64) -> Layout {
        let chip_height = CHIP_ROW_HEIGHT * text_scale;
        let size = (
            display.frame.width / display.scale,
            display.frame.height / display.scale,
        );
        let (cw, ch) = grid_cells_size_for(size.0, size.1, rows);
        let w = cw + PANEL_PADDING * 2.0;
        let h = ch + PANEL_PADDING * 2.0 + chip_height + CHIP_GAP;
        // Rect.fromCenter: centre minus half the size.
        let card = WinRect::new(size.0 / 2.0 - w / 2.0, size.1 / 2.0 - h / 2.0, w, h);
        let chip = WinRect::new(
            card.x + PANEL_PADDING,
            card.y + PANEL_PADDING,
            card.width - PANEL_PADDING * 2.0,
            chip_height,
        );
        // Rect.fromLTRB, as the Dart builds it.
        let left = card.x + PANEL_PADDING;
        let top = card.y + PANEL_PADDING + chip_height + CHIP_GAP;
        let right = card.x + card.width - PANEL_PADDING;
        let bottom = card.y + card.height - PANEL_PADDING;
        let cells = WinRect::new(left, top, right - left, bottom - top);
        let hint = WinRect::new(
            card.x,
            card.y + card.height + HINT_OFFSET,
            card.width,
            HINT_HEIGHT,
        );
        Layout {
            size,
            card,
            chip,
            cells,
            hint,
        }
    }
}

/// Flutter's `Rect.contains`: the left and top edges in, the right and bottom out.
pub fn contains(r: WinRect, p: (f64, f64)) -> bool {
    p.0 >= r.x && p.0 < r.x + r.width && p.1 >= r.y && p.1 < r.y + r.height
}

/// What a panel's view draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelState {
    pub layout: Layout,
    /// False on every display but the one under the pointer: drawn at 0.4 and
    /// taking no input.
    pub active: bool,
    /// The hovered or dragged block (a bare hover is a 1x1 block).
    pub block: Option<CellBlock>,
    /// A press is held on this panel: the block draws as committed-looking.
    pub dragging: bool,
    /// Where the block lands, in this panel's local pixels.
    pub preview: Option<WinRect>,
}

struct Panel {
    info: DisplayInfo,
    layout: Layout,
    anchor: Option<Cell>,
    focus: Option<Cell>,
}

/// One summon. A new summon is a new `Session`, so nothing selected in an
/// earlier one can survive into it (`GridOverlay.sessionId`).
pub struct Session {
    id: SessionId,
    panels: Vec<Panel>,
    active: DisplayId,
    /// The display a press began on, until its release (`pressLockedPanel`).
    locked: Option<DisplayId>,
    cols: u32,
    rows: u32,
    gap: f64,
    strings: Strings,
    text_scale: f64,
    /// The session was dismissed: its panels may still be on screen (fading
    /// out on macOS) but take nothing (`end`).
    ended: bool,
    /// The last selection change spoken through the live region, numbered
    /// from 1: the active panel's tree carries it.
    spoken: Option<(u64, String)>,
    /// The last number given to an announcement in this session: never reused,
    /// so a new announcement is always a new node (fix round 2).
    spoken_seq: u64,
}

impl Session {
    /// A session over `displays` with `active` under the pointer, on
    /// Orthant's default grid (6 by 6) with gaps off. An `active` that is not
    /// among `displays` falls back to the first.
    pub fn new(id: SessionId, displays: Vec<DisplayInfo>, active: DisplayId) -> Session {
        Self::with_grid(
            id,
            displays,
            active,
            DEFAULT_GRID_COLS,
            DEFAULT_GRID_ROWS,
            0.0,
        )
    }

    /// Captures the live grid dimensions and gap for the lifetime of a summon.
    pub fn with_grid(
        id: SessionId,
        displays: Vec<DisplayInfo>,
        active: DisplayId,
        cols: u32,
        rows: u32,
        gap: f64,
    ) -> Session {
        let active = if displays.iter().any(|d| d.id == active) {
            active
        } else {
            displays.first().map_or(active, |d| d.id)
        };
        let panels = displays
            .into_iter()
            .map(|info| Panel {
                info,
                layout: Layout::for_display(&info, rows),
                anchor: None,
                focus: None,
            })
            .collect();
        Session {
            id,
            panels,
            active,
            locked: None,
            cols,
            rows,
            gap,
            strings: Strings {
                lang: Lang::En,
                app: "Orthant",
            },
            text_scale: 1.0,
            ended: false,
            spoken: None,
            spoken_seq: 0,
        }
    }

    pub fn with_words(mut self, strings: Strings, text_scale: f64) -> Session {
        self.strings = strings;
        self.text_scale = text_scale;
        for panel in &mut self.panels {
            panel.layout = Layout::with_text(&panel.info, self.rows, text_scale);
        }
        self
    }

    pub fn strings(&self) -> Strings {
        self.strings
    }

    pub fn text_scale(&self) -> f64 {
        self.text_scale
    }

    /// The session is over (Orthant's `session = nil // invalidate
    /// immediately`): a panel still fading out takes no hover, press or
    /// release, and says nothing.
    pub fn end(&mut self) {
        self.ended = true;
        self.locked = None;
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    fn panel_mut(&mut self, d: DisplayId) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|p| p.info.id == d)
    }

    fn cell_at(&self, p: &Panel, local: (f64, f64)) -> Cell {
        let c = p.layout.cells;
        point_to_cell(
            (local.0 - c.x, local.1 - c.y),
            (c.width, c.height),
            self.cols,
            self.rows,
        )
    }

    /// The panel that owns the gesture: the press-locked one, else the active
    /// one (`pressLockedPanel ?? activePanel`).
    fn owner(&self) -> DisplayId {
        self.locked.unwrap_or(self.active)
    }

    fn target(&self, p: &Panel) -> Option<Commit> {
        let f = p.focus?;
        let block = block_from(p.anchor.unwrap_or(f), f);
        let rect = target_rect(
            block,
            p.info.frame,
            self.cols,
            self.rows,
            self.gap,
            p.info.scale,
        );
        Some(Commit {
            block,
            rect,
            display: p.info.id,
        })
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    pub fn active(&self) -> DisplayId {
        self.active
    }

    pub fn grid(&self) -> (u32, u32) {
        (self.cols, self.rows)
    }

    pub fn displays(&self) -> Vec<DisplayInfo> {
        self.panels.iter().map(|p| p.info).collect()
    }

    /// Where `d`'s selection would land, in global placement units, or None
    /// with nothing selected there (`_effectiveTarget`).
    pub fn target_of(&self, d: DisplayId) -> Option<Commit> {
        self.panels
            .iter()
            .find(|p| p.info.id == d)
            .and_then(|p| self.target(p))
    }

    /// Queues `text` for the live region (`announce`): each call is a new
    /// announcement, even of the same words.
    pub fn speak(&mut self, text: String) {
        self.spoken_seq += 1;
        self.spoken = Some((self.spoken_seq, text));
    }

    /// The last announcement queued for the live region, with its number.
    pub fn spoken(&self) -> Option<(u64, String)> {
        self.spoken.clone()
    }

    /// What `d`'s panel shows, or None for a display the session lacks.
    pub fn panel(&self, d: DisplayId) -> Option<PanelState> {
        let p = self.panels.iter().find(|p| p.info.id == d)?;
        let target = self.target(p);
        Some(PanelState {
            layout: p.layout,
            active: d == self.active,
            block: target.map(|t| t.block),
            dragging: p.anchor.is_some(),
            preview: target.map(|t| preview_to_local(t.rect, p.info.frame, p.info.scale)),
        })
    }

    /// The pointer moved with no button held (`_onPointerHover`). True when
    /// the panel's selection changed.
    pub fn hover(&mut self, d: DisplayId, local: (f64, f64)) -> bool {
        if d != self.active {
            return false;
        }
        let Some(i) = self.panels.iter().position(|p| p.info.id == d) else {
            return false;
        };
        let p = &self.panels[i];
        if p.anchor.is_some() {
            return false;
        }
        let next = contains(p.layout.cells, local).then(|| self.cell_at(p, local));
        let p = &mut self.panels[i];
        let changed = next != p.focus;
        p.focus = next;
        changed
    }

    /// A press at `local` on `d` (`_onPointerDown`, then `beginDrag`).
    pub fn press(&mut self, d: DisplayId, local: (f64, f64), primary: bool) -> PressOutcome {
        // An inactive panel takes no press (`if (!widget.active) return`),
        // and neither does any panel while a press is held: a second one
        // neither restarts the drag nor cancels it.
        if d != self.active || self.locked.is_some() {
            return PressOutcome::Ignored;
        }
        let Some(i) = self.panels.iter().position(|p| p.info.id == d) else {
            return PressOutcome::Ignored;
        };
        let p = &self.panels[i];
        if !contains(p.layout.card, local) {
            return PressOutcome::Cancel;
        }
        // On the card but not a cell: the chip or the padding. A near-miss
        // inside the card is not a dismiss gesture.
        if !contains(p.layout.cells, local) {
            return PressOutcome::Ignored;
        }
        // Primary only: a secondary press's release would otherwise snap the
        // window to whatever the hover showed.
        if !primary {
            return PressOutcome::Ignored;
        }
        let cell = self.cell_at(p, local);
        let p = &mut self.panels[i];
        p.anchor = Some(cell);
        p.focus = Some(cell);
        // Native locks the drag to this display at press, not release.
        self.locked = Some(d);
        PressOutcome::Begin
    }

    /// The pointer moved with a button held (`_onPointerMove`). Only the
    /// display the press locked takes it. True when the selection changed.
    pub fn drag(&mut self, d: DisplayId, local: (f64, f64)) -> bool {
        if self.locked != Some(d) || d != self.active {
            return false;
        }
        let Some(i) = self.panels.iter().position(|p| p.info.id == d) else {
            return false;
        };
        let p = &self.panels[i];
        if p.anchor.is_none() {
            return false;
        }
        let cell = self.cell_at(p, local);
        let p = &mut self.panels[i];
        let changed = p.focus != Some(cell);
        p.focus = Some(cell);
        changed
    }

    /// Abandon an interrupted pointer gesture without placing or dismissing.
    /// A keyboard selection has no press lock and survives this check.
    pub fn cancel_drag(&mut self) -> bool {
        let Some(owner) = self.locked.take() else {
            return false;
        };
        if let Some(panel) = self.panel_mut(owner) {
            panel.anchor = None;
            panel.focus = None;
        }
        self.spoken = None;
        true
    }

    /// A release (`_onPointerUp`): the block a press on `d` selected, or None
    /// when no press began a selection there.
    pub fn release(&mut self, d: DisplayId) -> Option<Commit> {
        // Only the panel that owns the gesture may commit, and only after a
        // press that began a selection there.
        if self.locked != Some(d) {
            return None;
        }
        self.locked = None;
        let i = self.panels.iter().position(|p| p.info.id == d)?;
        self.panels[i].anchor?;
        let commit = self.target(&self.panels[i]);
        self.panels[i].anchor = None;
        commit
    }

    /// The pointer entered `d`'s panel (`becameActive`). Ignored while a drag
    /// holds the lock; otherwise `d` becomes active and every other panel
    /// drops its selection. True when the active display changed.
    pub fn pointer_entered(&mut self, d: DisplayId) -> bool {
        if self.locked.is_some() || d == self.active || !self.panels.iter().any(|p| p.info.id == d)
        {
            return false;
        }
        self.active = d;
        // Going inactive drops the selection, or the panel left behind keeps
        // drawing a dimmed preview beside the live one (`didUpdateWidget`).
        for p in self.panels.iter_mut().filter(|p| p.info.id != d) {
            p.anchor = None;
            p.focus = None;
        }
        // And what it last said: the newly active panel's live region must not
        // say the old panel's sentence again.
        self.spoken = None;
        true
    }

    /// An arrow, relayed to the panel that owns the gesture (`moveSelection`):
    /// the press-locked one, else the active one. True when the block changed.
    pub fn move_selection(&mut self, dir: GridDirection, extend: bool) -> bool {
        let owner = self.owner();
        // The Dart side's `if (!widget.active) return`: only an active panel
        // moves. The owner is always the active one (a lock holds activity).
        if owner != self.active {
            return false;
        }
        let (cols, rows) = (self.cols, self.rows);
        let Some(p) = self.panel_mut(owner) else {
            return false;
        };
        let before = p.focus.map(|f| block_from(p.anchor.unwrap_or(f), f));
        let (anchor, focus) = move_selection_for(p.anchor, p.focus, dir, extend, cols, rows);
        p.anchor = anchor;
        p.focus = focus;
        let after = p.focus.map(|f| block_from(p.anchor.unwrap_or(f), f));
        after != before
    }

    /// The place key (`commitCurrent`): the current block, or None with
    /// nothing selected.
    pub fn commit_current(&self) -> Option<Commit> {
        let owner = self.owner();
        self.panels
            .iter()
            .find(|p| p.info.id == owner)
            .and_then(|p| self.target(p))
    }

    /// The save chord (`saveCurrent`): as `commit_current`, and None with
    /// nothing selected rather than a guessed corner.
    pub fn save_current(&self) -> Option<Commit> {
        self.commit_current()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two displays side by side, as Orthant's tests set them: a 1440x900
    /// primary and a 1920x1080 to its right, both at scale 1.
    fn two() -> Vec<DisplayInfo> {
        vec![
            DisplayInfo {
                id: DisplayId(1),
                frame: WinRect::new(0.0, 0.0, 1440.0, 900.0),
                scale: 1.0,
            },
            DisplayInfo {
                id: DisplayId(2),
                frame: WinRect::new(1440.0, 0.0, 1920.0, 1080.0),
                scale: 1.0,
            },
        ]
    }

    const A: DisplayId = DisplayId(1);
    const B: DisplayId = DisplayId(2);

    /// The centre of cell (col, row) of `d`'s panel, in its local pixels.
    fn cell_at(s: &Session, d: DisplayId, col: u32, row: u32) -> (f64, f64) {
        let l = s.panel(d).unwrap().layout;
        let (cols, rows) = s.grid();
        let w = l.cells.width / f64::from(cols);
        let h = l.cells.height / f64::from(rows);
        (
            l.cells.x + (f64::from(col) + 0.5) * w,
            l.cells.y + (f64::from(row) + 0.5) * h,
        )
    }

    fn block(c0: u32, r0: u32, c1: u32, r1: u32) -> CellBlock {
        CellBlock { c0, r0, c1, r1 }
    }

    #[test]
    fn layout_matches_grid_overlay() {
        // 1440x900 at scale 1: cells 360 wide (a quarter), 225 tall (the
        // aspect ratio); the card adds 9 of padding round, and the chip row
        // and its gap on top.
        let d = two()[0];
        let l = Layout::for_display(&d, 6);
        assert_eq!(l.size, (1440.0, 900.0));
        assert_eq!(l.card, WinRect::new(531.0, 316.5, 378.0, 267.0));
        assert_eq!(l.chip, WinRect::new(540.0, 325.5, 360.0, 16.0));
        assert_eq!(l.cells, WinRect::new(540.0, 349.5, 360.0, 225.0));
        assert_eq!(l.hint, WinRect::new(531.0, 590.5, 378.0, 14.0));
        // Windows at 150 %: laid out in logical pixels.
        let w = DisplayInfo {
            id: DisplayId(3),
            frame: WinRect::new(0.0, 0.0, 2880.0, 1800.0),
            scale: 1.5,
        };
        assert_eq!(Layout::for_display(&w, 6).size, (1920.0, 1200.0));
    }

    #[test]
    fn custom_grid_changes_panel_layout_and_drag_geometry() {
        let display = DisplayInfo {
            id: A,
            frame: WinRect::new(-300.0, 100.0, 1200.0, 360.0),
            scale: 1.5,
        };
        let mut session = Session::with_grid(SessionId(7), vec![display], A, 4, 4, 12.0);
        assert_eq!(session.grid(), (4, 4));
        // The 4-row height floor wins over the proportional height (84).
        assert_eq!(
            session.panel(A).unwrap().layout.cells,
            WinRect::new(260.0, 88.0, 280.0, 88.0)
        );
        assert_eq!(session.press(A, (365.0, 121.0), true), PressOutcome::Begin);
        assert!(session.drag(A, (435.0, 143.0)));
        let panel = session.panel(A).unwrap();
        assert_eq!(panel.block, Some(block(1, 1, 2, 2)));
        assert_eq!(panel.preview, Some(WinRect::new(209.0, 69.0, 382.0, 102.0)));
        let commit = session.release(A).unwrap();
        assert_eq!(commit.block, block(1, 1, 2, 2));
        assert_eq!(commit.rect, WinRect::new(13.5, 203.5, 573.0, 153.0));
    }

    #[test]
    fn hover_selects_one_cell_and_release_after_a_press_commits_it() {
        let mut s = Session::new(SessionId(7), two(), A);
        assert!(s.hover(A, cell_at(&s, A, 2, 3)));
        let p = s.panel(A).unwrap();
        assert_eq!(p.block, Some(block(2, 3, 2, 3)));
        assert!(!p.dragging);
        assert!(p.preview.is_some());
        assert_eq!(s.press(A, cell_at(&s, A, 1, 1), true), PressOutcome::Begin);
        assert!(s.panel(A).unwrap().dragging);
        assert!(s.drag(A, cell_at(&s, A, 3, 2)));
        let c = s.release(A).expect("a press began a selection");
        assert_eq!(c.block, block(1, 1, 3, 2));
        // 1440x900 in sixths: x 240..960, y 150..450.
        assert_eq!(c.rect, WinRect::new(240.0, 150.0, 720.0, 300.0));
    }

    #[test]
    fn drag_locks_to_its_display() {
        let mut s = Session::new(SessionId(1), two(), A);
        assert_eq!(s.press(A, cell_at(&s, A, 0, 0), true), PressOutcome::Begin);
        // The pointer crosses onto B mid-drag: B does not become active, A
        // keeps its drag, and B's moves change nothing.
        assert!(!s.pointer_entered(B));
        assert_eq!(s.active(), A);
        let to_b = cell_at(&s, B, 4, 4);
        assert!(!s.hover(B, to_b));
        assert!(!s.drag(B, to_b));
        assert_eq!(s.panel(B).unwrap().block, None);
        assert!(s.panel(A).unwrap().dragging);
        // A press-locked drag still follows the pointer on A, clamped.
        assert!(s.drag(A, (10_000.0, 10_000.0)));
        assert_eq!(s.panel(A).unwrap().block, Some(block(0, 0, 5, 5)));
        // A release reported by B commits nothing; A's commits A's block.
        assert_eq!(s.release(B), None);
        assert_eq!(s.release(A).map(|c| c.block), Some(block(0, 0, 5, 5)));
        // The lock is gone with the release: B may become active now.
        assert!(s.pointer_entered(B));
        assert_eq!(s.active(), B);
    }

    #[test]
    fn a_release_reported_by_another_display_keeps_the_lock() {
        let mut s = Session::new(SessionId(1), two(), A);
        s.press(A, cell_at(&s, A, 0, 0), true);
        assert_eq!(s.release(B), None);
        // Still locked to A: B cannot take over, and A's drag goes on.
        assert!(!s.pointer_entered(B), "the lock survived B's release");
        assert_eq!(s.active(), A);
        assert!(s.drag(A, cell_at(&s, A, 2, 0)));
        assert_eq!(s.release(A).map(|c| c.block), Some(block(0, 0, 2, 0)));
    }

    #[test]
    fn hover_does_not_overwrite_an_arrow_selection() {
        let mut s = Session::new(SessionId(1), two(), A);
        s.move_selection(GridDirection::Right, false);
        s.move_selection(GridDirection::Right, true);
        assert_eq!(s.panel(A).unwrap().block, Some(block(0, 0, 1, 0)));
        // Orthant's hover returns while an anchor is set (`_anchor != null`).
        assert!(!s.hover(A, cell_at(&s, A, 4, 4)));
        assert_eq!(s.panel(A).unwrap().block, Some(block(0, 0, 1, 0)));
    }

    #[test]
    fn a_drag_with_no_press_of_its_own_moves_nothing() {
        // An arrow selection (anchor set) and a button held from a press on
        // the chip, which began nothing: the move is not a drag.
        let mut s = Session::new(SessionId(1), two(), A);
        s.move_selection(GridDirection::Right, false);
        s.move_selection(GridDirection::Down, true);
        let chip = s.panel(A).unwrap().layout.chip;
        assert_eq!(
            s.press(A, (chip.x + 2.0, chip.y + 2.0), true),
            PressOutcome::Ignored
        );
        assert!(!s.drag(A, cell_at(&s, A, 4, 4)));
        assert_eq!(s.panel(A).unwrap().block, Some(block(0, 0, 0, 1)));
    }

    #[test]
    fn a_press_while_one_is_held_is_ignored() {
        let mut s = Session::new(SessionId(1), two(), A);
        s.press(A, cell_at(&s, A, 0, 0), true);
        assert_eq!(
            s.press(A, cell_at(&s, A, 5, 5), true),
            PressOutcome::Ignored
        );
        assert_eq!(
            s.press(A, (1.0, 1.0), true),
            PressOutcome::Ignored,
            "not even a cancel"
        );
        assert_eq!(s.release(A).map(|c| c.block), Some(block(0, 0, 0, 0)));
    }

    #[test]
    fn contains_takes_the_left_and_top_edges_only() {
        let r = WinRect::new(10.0, 20.0, 30.0, 40.0);
        assert!(contains(r, (10.0, 20.0)));
        assert!(contains(r, (39.999, 59.999)));
        assert!(!contains(r, (40.0, 30.0)), "the right edge is out");
        assert!(!contains(r, (20.0, 60.0)), "the bottom edge is out");
        assert!(!contains(r, (9.999, 30.0)));
        assert!(!contains(r, (20.0, 19.999)));
        // At the cells' right edge a press is chrome, not a seventh column.
        let mut s = Session::new(SessionId(1), two(), A);
        let c = s.panel(A).unwrap().layout.cells;
        assert_eq!(
            s.press(A, (c.x + c.width, c.y + 10.0), true),
            PressOutcome::Ignored
        );
    }

    #[test]
    fn entering_another_display_clears_the_one_left() {
        let mut s = Session::new(SessionId(1), two(), A);
        s.hover(A, cell_at(&s, A, 1, 1));
        assert!(s.pointer_entered(B));
        assert_eq!(
            s.panel(A).unwrap().block,
            None,
            "no ghost preview on the display left"
        );
        assert!(!s.panel(A).unwrap().active);
        assert!(s.panel(B).unwrap().active);
        assert!(!s.pointer_entered(B), "already active");
    }

    #[test]
    fn secondary_press_starts_nothing() {
        let mut s = Session::new(SessionId(1), two(), A);
        // A hovered cell is showing; a secondary press on a cell begins no
        // selection, and its release must not commit the hover.
        s.hover(A, cell_at(&s, A, 2, 2));
        assert_eq!(
            s.press(A, cell_at(&s, A, 2, 2), false),
            PressOutcome::Ignored
        );
        assert!(!s.panel(A).unwrap().dragging);
        assert_eq!(s.release(A), None);
        // A secondary press off the card still cancels, as Orthant checks the
        // card before the button.
        assert_eq!(s.press(A, (2.0, 2.0), false), PressOutcome::Cancel);
    }

    #[test]
    fn press_on_chip_is_ignored() {
        let mut s = Session::new(SessionId(1), two(), A);
        let l = s.panel(A).unwrap().layout;
        let chip = (l.chip.x + 4.0, l.chip.y + 4.0);
        assert_eq!(s.press(A, chip, true), PressOutcome::Ignored);
        // The padding between the card's edge and the cells is chrome too.
        assert_eq!(
            s.press(A, (l.card.x + 2.0, l.cells.y + 20.0), true),
            PressOutcome::Ignored
        );
        assert_eq!(s.panel(A).unwrap().block, None);
        assert_eq!(s.release(A), None);
        // Off the card is a cancel, not ignored.
        assert_eq!(
            s.press(A, (l.card.x - 1.0, l.card.y), true),
            PressOutcome::Cancel
        );
    }

    #[test]
    fn release_without_press_commits_nothing() {
        let mut s = Session::new(SessionId(1), two(), A);
        assert_eq!(s.release(A), None);
        s.hover(A, cell_at(&s, A, 3, 3));
        assert_eq!(s.release(A), None, "a hover is not a press");
        assert_eq!(
            s.panel(A).unwrap().block,
            Some(block(3, 3, 3, 3)),
            "and the hover stays"
        );
    }

    #[test]
    fn new_session_clears_selection() {
        let mut first = Session::new(SessionId(1), two(), A);
        first.hover(A, cell_at(&first, A, 1, 1));
        first.move_selection(GridDirection::Right, true);
        assert!(first.commit_current().is_some());
        let second = Session::new(SessionId(2), first.displays(), A);
        assert_eq!(second.id(), SessionId(2));
        for d in [A, B] {
            assert_eq!(second.panel(d).unwrap().block, None);
            assert!(!second.panel(d).unwrap().dragging);
        }
        assert_eq!(second.commit_current(), None);
    }

    #[test]
    fn inactive_display_ignores_arrows() {
        let mut s = Session::new(SessionId(1), two(), A);
        assert!(s.move_selection(GridDirection::Down, false));
        assert_eq!(
            s.panel(A).unwrap().block,
            Some(block(0, 0, 0, 0)),
            "the first arrow selects the top-left"
        );
        assert!(s.move_selection(GridDirection::Right, false));
        assert_eq!(
            s.panel(B).unwrap().block,
            None,
            "B is inactive: the arrows went to A"
        );
        // Arrows follow the active display.
        s.pointer_entered(B);
        assert!(s.move_selection(GridDirection::Right, true));
        assert_eq!(s.panel(A).unwrap().block, None);
        assert_eq!(s.panel(B).unwrap().block, Some(block(0, 0, 0, 0)));
        // While a drag on B holds the lock, arrows still go to B.
        s.press(B, cell_at(&s, B, 2, 2), true);
        s.pointer_entered(A);
        assert!(s.move_selection(GridDirection::Right, true));
        assert_eq!(s.panel(A).unwrap().block, None);
        assert_eq!(s.panel(B).unwrap().block, Some(block(2, 2, 3, 2)));
        // Clamped at an edge: no change, so nothing to say.
        let mut t = Session::new(SessionId(2), two(), A);
        t.move_selection(GridDirection::Left, false);
        assert!(!t.move_selection(GridDirection::Left, false));
    }

    #[test]
    fn save_with_nothing_selected_is_none() {
        let mut s = Session::new(SessionId(1), two(), A);
        assert_eq!(s.save_current(), None);
        assert_eq!(s.commit_current(), None);
        s.hover(A, cell_at(&s, A, 5, 5));
        let saved = s.save_current().expect("a hovered cell is a selection");
        assert_eq!(saved.block, block(5, 5, 5, 5));
        assert_eq!(
            saved,
            s.commit_current().unwrap(),
            "save places what commit would"
        );
    }

    #[test]
    fn a_press_on_an_inactive_panel_does_nothing() {
        // Orthant's `if (!widget.active) return`: the view reports the entry
        // first, so a real press always lands on an active panel.
        let mut s = Session::new(SessionId(1), two(), A);
        assert_eq!(
            s.press(B, cell_at(&s, B, 1, 1), true),
            PressOutcome::Ignored
        );
        assert_eq!(s.panel(B).unwrap().block, None);
    }

    #[test]
    fn a_commit_lands_in_global_units_on_a_scaled_display() {
        // Windows at 150 %: the panel is 1920x1200 logical over 2880x1800
        // physical at x 2560, and the commit is physical (targetRect).
        let d = DisplayInfo {
            id: DisplayId(3),
            frame: WinRect::new(2560.0, 0.0, 2880.0, 1800.0),
            scale: 1.5,
        };
        let mut s = Session::new(SessionId(1), vec![d], DisplayId(3));
        s.hover(DisplayId(3), cell_at(&s, DisplayId(3), 0, 0));
        let c = s.commit_current().unwrap();
        assert_eq!(c.rect, WinRect::new(2560.0, 0.0, 480.0, 300.0));
        // And the preview is drawn back in logical pixels.
        assert_eq!(
            s.panel(DisplayId(3)).unwrap().preview,
            Some(WinRect::new(0.0, 0.0, 320.0, 200.0))
        );
    }

    #[test]
    fn an_unknown_active_display_falls_back_to_the_first() {
        let s = Session::new(SessionId(1), two(), DisplayId(9));
        assert_eq!(s.active(), A);
    }

    #[test]
    fn dismiss_reasons_cover_every_variant_exhaustively() {
        let all = [
            (DismissReason::Esc, "esc"),
            (DismissReason::ClickAway, "click-away"),
            (DismissReason::Committed, "commit"),
            (DismissReason::DisplaysChanged, "displays"),
            (DismissReason::Hide, "hide"),
            (DismissReason::Unsupported, "unsupported"),
        ];
        for (r, s) in all {
            assert_eq!(r.label(), s);
        }
    }

    #[test]
    fn the_strip_grows_with_the_text() {
        let d = two()[0];
        let normal = Layout::for_display(&d, 6);
        assert_eq!(Layout::with_text(&d, 6, 1.0), normal);
        let large = Layout::with_text(&d, 6, 2.25);
        assert_eq!(large.chip.height, 36.0);
        assert_eq!(large.card.height, normal.card.height + 20.0);
        assert_eq!(large.card.width, normal.card.width);
        assert_eq!(
            (large.cells.width, large.cells.height),
            (normal.cells.width, normal.cells.height)
        );
        assert_eq!(large.cells.y, large.chip.y + large.chip.height + CHIP_GAP);
    }
}
