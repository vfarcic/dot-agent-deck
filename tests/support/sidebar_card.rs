//! The sidebar cards of a TUI grid, each read from its title row to its own
//! bottom border: how many rows a card fills depends on what its agent
//! printed, so a fixed number of rows can miss its end or read the next card.
//! `tests/e2e_control_plane.rs` (`substrate/pane/002`) and the docs
//! screenshots share it.

/// The first card in `grid` whose title row `is_title` accepts, to its bottom
/// border, each row cut at the card's own right border so the pane beside it
/// is not read. Empty when no card matches.
pub fn card(grid: &str, is_title: impl Fn(&str) -> bool) -> Vec<String> {
    let cut = |line: &str| {
        let mut row = String::new();
        for (i, ch) in line.chars().enumerate() {
            row.push(ch);
            if i > 0 && matches!(ch, '┐' | '┓' | '│' | '┃' | '┘' | '┛') {
                break;
            }
        }
        row
    };
    let mut rows = Vec::new();
    for row in grid.lines().map(cut).skip_while(|row| !is_title(row)) {
        let bottom = row.contains('┘') || row.contains('┛');
        rows.push(row);
        if bottom {
            break;
        }
    }
    rows
}

/// The ended card of `role`, marked `Substrate · link lost`.
pub fn link_lost_card(grid: &str, role: &str) -> Vec<String> {
    let title = format!(" {role}  Substrate · link lost ");
    card(grid, |row| row.contains(&title) && row.contains("Exited"))
}
