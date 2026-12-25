//! The free home screen: everything on it stands on a grid of 12×12 cells that covers the
//! whole screen, and nothing may stand on anything else. The window's mouse and the
//! assistant's actions both go through here, so they obey the same rules.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::look::{Card, Look, TodaySide};

pub const COLS: u8 = 12;
pub const ROWS: u8 = 12;
/// the greeting with the status, and the voice button; the rest are `home.cards`
pub const HELLO: &str = "hello";
pub const ORB: &str = "orb";

/// a place in cells: the left top corner and the size
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

/// who stands where
pub type Places = BTreeMap<String, Cell>;

/// every thing on home with its place, and those there was no room for
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Arranged {
    pub places: Places,
    pub no_room: Vec<String>,
}

const fn cell(x: u8, y: u8, w: u8, h: u8) -> Cell {
    Cell { x, y, w, h }
}

impl Cell {
    pub fn overlaps(&self, o: &Cell) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    /// on the grid and not smaller than `name` can be
    fn check(&self, name: &str) -> Result<(), String> {
        let (w, h) = min_size(name);
        if self.w < w || self.h < h {
            return Err(format!("{name}: the smallest size is {w}×{h} cells"));
        }
        if u16::from(self.x) + u16::from(self.w) > u16::from(COLS)
            || u16::from(self.y) + u16::from(self.h) > u16::from(ROWS)
        {
            return Err(format!(
                "{name}: x+w and y+h must stay within {COLS}×{ROWS}"
            ));
        }
        Ok(())
    }
}

pub fn min_size(name: &str) -> (u8, u8) {
    match name {
        ORB => (3, 4),
        _ => (2, 2),
    }
}

/// the grid's names: `hello`, `orb` and the cards. `link` has no place: the status in the
/// greeting says the same
fn check_name(name: &str) -> Result<(), String> {
    if name == HELLO || name == ORB {
        return Ok(());
    }
    match name.parse::<Card>() {
        Ok(Card::Link) => Err("link has no place on the grid".into()),
        Ok(_) => Ok(()),
        Err(_) => Err(format!(
            "'{name}': expected hello, orb, suggest, reply, last_chat or block:<id>"
        )),
    }
}

fn read(name: &str, v: &Value) -> Result<Cell, String> {
    check_name(name)?;
    let n: Vec<u8> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect();
    let [x, y, w, h] = n[..] else {
        return Err(format!(
            "{name}: expected [x, y, w, h], four whole numbers of cells"
        ));
    };
    let c = cell(x, y, w, h);
    c.check(name)?;
    Ok(c)
}

/// two that stand on each other
pub fn clash(places: &Places) -> Option<(&str, &str)> {
    let all: Vec<_> = places.iter().collect();
    all.iter().enumerate().find_map(|(i, (a, ca))| {
        let other = all[i + 1..].iter().find(|(_, cb)| ca.overlaps(cb));
        other.map(|(b, _)| (a.as_str(), b.as_str()))
    })
}

/// `{"orb": [x, y, w, h], …}`, every rule checked
pub fn parse(v: &Value) -> Result<Places, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| "expected an object: name to [x, y, w, h]".to_string())?;
    let mut out = Places::new();
    for (name, v) in obj {
        out.insert(name.clone(), read(name, v)?);
    }
    if let Some((a, b)) = clash(&out) {
        return Err(format!("{a} and {b} stand on each other"));
    }
    Ok(out)
}

/// [`parse`] for a file edited by hand: what breaks a rule is left out, with the reason
pub fn parse_lenient(v: &Value) -> (Places, Vec<String>) {
    let (mut out, mut bad) = (Places::new(), Vec::new());
    let Some(obj) = v.as_object() else {
        return (out, vec!["expected an object".into()]);
    };
    for (name, v) in obj {
        match read(name, v) {
            Ok(c) if out.values().any(|o| c.overlaps(o)) => {
                bad.push(format!("{name}: stands on something else"))
            }
            Ok(c) => {
                out.insert(name.clone(), c);
            }
            Err(e) => bad.push(e),
        }
    }
    (out, bad)
}

pub fn to_json(places: &Places) -> Value {
    places
        .iter()
        .map(|(n, c)| (n.clone(), json!([c.x, c.y, c.w, c.h])))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// the free place of this size closest to where it is wanted
fn nearest(places: &Places, want: Cell) -> Option<Cell> {
    let free = |c: &Cell| !places.values().any(|o| c.overlaps(o));
    let far = |c: &Cell| {
        let (dx, dy) = (
            i32::from(c.x) - i32::from(want.x),
            i32::from(c.y) - i32::from(want.y),
        );
        dx * dx + dy * dy
    };
    (0..=ROWS.checked_sub(want.h)?)
        .flat_map(|y| (0..=COLS.saturating_sub(want.w)).map(move |x| (x, y)))
        .map(|(x, y)| cell(x, y, want.w, want.h))
        .filter(free)
        .min_by_key(far)
}

/// where `name`, dragged to `x`, `y` (cells, may be off the grid), lands: there, or the
/// nearest free place of its size. `None`: nowhere, it stays
pub fn moved(places: &Places, name: &str, x: i32, y: i32) -> Option<Cell> {
    let c = *places.get(name)?;
    let mut others = places.clone();
    others.remove(name);
    let at = |v: i32, max: u8| v.clamp(0, i32::from(max)) as u8;
    nearest(
        &others,
        cell(at(x, COLS - c.w), at(y, ROWS - c.h), c.w, c.h),
    )
}

/// `name` pulled by its corner to `w`×`h`: it grows until it meets a neighbour
pub fn resized(places: &Places, name: &str, w: i32, h: i32) -> Option<Cell> {
    let c = *places.get(name)?;
    let (mw, mh) = min_size(name);
    let want_w = w.clamp(i32::from(mw), i32::from(COLS - c.x)) as u8;
    let want_h = h.clamp(i32::from(mh), i32::from(ROWS - c.y)) as u8;
    let free = |n: &Cell| {
        let mut others = places.iter().filter(|(k, _)| *k != name);
        !others.any(|(_, o)| n.overlaps(o))
    };
    (mw..=want_w)
        .flat_map(|w| (mh..=want_h).map(move |h| (w, h)))
        .map(|(w, h)| cell(c.x, c.y, w, h))
        .filter(free)
        .min_by_key(|n| u16::from(want_w - n.w) + u16::from(want_h - n.h))
}

/// how many rows a card takes when nobody measured it
fn usual_rows(name: &str) -> u8 {
    match name {
        "suggest" => 4,
        "last_chat" => 2,
        _ => 3,
    }
}

/// give each of `names` without a place one: beside the right edge first, smaller when
/// there is no room
fn add(places: &mut Places, names: &[String], rows: &dyn Fn(&str) -> u8) -> Vec<String> {
    let mut no_room = Vec::new();
    for name in names {
        if places.contains_key(name) {
            continue;
        }
        let h = rows(name).clamp(2, ROWS);
        let sizes: &[(u8, u8)] = match name.as_str() {
            ORB => &[(7, 10), (6, 8), (5, 6), (4, 5), (3, 4)],
            HELLO => &[(7, 2), (5, 2), (4, 2), (3, 2), (2, 2)],
            _ => &[(5, h), (4, h), (3, h), (5, 2), (4, 2), (3, 2), (2, 2)],
        };
        let x = |w: u8| match name.as_str() {
            ORB | HELLO => 0,
            _ => COLS - w,
        };
        let found = sizes
            .iter()
            .find_map(|&(w, h)| nearest(places, cell(x(w), 0, w, h)));
        match found {
            Some(c) => {
                places.insert(name.clone(), c);
            }
            None => no_room.push(name.clone()),
        }
    }
    no_room
}

/// what stands on the grid, in the order of `home.cards`
pub fn names(look: &Look) -> Vec<String> {
    let cards = look.cards.iter().filter(|c| **c != Card::Link);
    [HELLO.to_string(), ORB.to_string()]
        .into_iter()
        .chain(cards.map(|c| c.as_str().into_owned()))
        .collect()
}

/// the two columns of the usual home screen as places: the greeting over the voice button,
/// the cards in a column beside them; what does not fit there goes under the button.
/// `rows`: how tall a card is; all are cut shorter when there are many
pub fn from_columns(look: &Look, rows: &dyn Fn(&str) -> u8) -> Arranged {
    let tries = (2..=6)
        .rev()
        .map(|tallest| columns(look, &|n| rows(n).clamp(2, tallest)));
    let mut last = Arranged::default();
    for a in tries {
        last = a;
        if last.no_room.is_empty() {
            break;
        }
    }
    last
}

fn columns(look: &Look, rows: &dyn Fn(&str) -> u8) -> Arranged {
    let names = names(look);
    let mut places = Places::new();
    let (mut y, mut left) = (0, Vec::new());
    for name in &names[2..] {
        let h = rows(name);
        if y + h <= ROWS {
            places.insert(name.clone(), cell(7, y, 5, h));
            y += h;
        } else {
            left.push(name);
        }
    }
    let mut bottom = ROWS;
    for pair in left.chunks(2) {
        let h = pair.iter().map(|n| rows(n)).max().unwrap_or(2).min(3);
        // the greeting and the smallest voice button stay
        if bottom < h + 6 {
            break;
        }
        bottom -= h;
        for (i, name) in pair.iter().enumerate() {
            let (x, w) = match (pair.len(), i) {
                (1, _) => (0, 7),
                (_, 0) => (0, 4),
                _ => (4, 3),
            };
            places.insert((*name).clone(), cell(x, bottom, w, h));
        }
    }
    places.insert(HELLO.into(), cell(0, 0, 7, 2));
    places.insert(ORB.into(), cell(0, 2, 7, bottom - 2));
    let no_room = add(&mut places, &names, rows);
    if look.today == TodaySide::Left {
        for c in places.values_mut() {
            c.x = COLS - c.x - c.w;
        }
    }
    Arranged { places, no_room }
}

/// the free home screen of `look`: the saved places, and room found for what has none yet
/// (a new widget). The window and the assistant see the same
pub fn arranged(look: &Look) -> Arranged {
    if look.places.is_empty() {
        return from_columns(look, &usual_rows);
    }
    let names = names(look);
    let mut places = look.places.clone();
    // the place of a widget that is gone is free again
    places.retain(|n, _| names.contains(n));
    let no_room = add(&mut places, &names, &usual_rows);
    Arranged { places, no_room }
}

/// the grid as text, a letter for each thing, a dot for a free cell, and what the letters
/// mean: how the assistant sees the screen
pub fn map(places: &Places) -> (Vec<String>, BTreeMap<String, String>) {
    let mut grid = vec![vec!['.'; COLS.into()]; ROWS.into()];
    let mut legend = BTreeMap::new();
    for ((name, c), letter) in places.iter().zip('A'..='Z') {
        legend.insert(letter.to_string(), name.clone());
        for row in &mut grid[c.y.into()..(c.y + c.h).into()] {
            row[c.x.into()..(c.x + c.w).into()].fill(letter);
        }
    }
    let rows = grid.into_iter().map(|r| r.into_iter().collect()).collect();
    (rows, legend)
}

/// the biggest free places, at most three, none inside another
pub fn free(places: &Places) -> Vec<Cell> {
    let mut all: Vec<Cell> = Vec::new();
    for (x, y) in (0..ROWS).flat_map(|y| (0..COLS).map(move |x| (x, y))) {
        for (w, h) in (2..=COLS - x).flat_map(|w| (2..=ROWS - y).map(move |h| (w, h))) {
            let c = cell(x, y, w, h);
            if !places.values().any(|o| c.overlaps(o)) {
                all.push(c);
            }
        }
    }
    all.sort_by_key(|c| std::cmp::Reverse(u16::from(c.w) * u16::from(c.h)));
    let mut out: Vec<Cell> = Vec::new();
    for c in all {
        if out.len() < 3 && !out.iter().any(|o| o.overlaps(&c)) {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(blocks: usize) -> Look {
        let mut l = Look::default();
        let own = (0..blocks).map(|i| Card::Block(format!("b{i}")));
        l.cards = own.chain(l.cards.clone()).collect();
        l
    }

    fn sound(a: &Arranged) {
        assert_eq!(clash(&a.places), None, "{:?}", map(&a.places).0);
        for (n, c) in &a.places {
            c.check(n).unwrap();
        }
    }

    #[test]
    fn rules_are_checked() {
        let p = |v| parse(&v);
        assert!(p(json!({"orb": [0, 0, 6, 6], "block:clock": [6, 0, 3, 2]})).is_ok());
        for (bad, why) in [
            (
                json!({"orb": [0, 0, 6, 6], "hello": [5, 5, 3, 2]}),
                "each other",
            ),
            (json!({"orb": [8, 0, 6, 6]}), "within"),
            (json!({"orb": [0, 0, 2, 2]}), "smallest"),
            (json!({"orb": [250, 0, 250, 6]}), "within"),
            (json!({"clock": [0, 0, 3, 2]}), "block:<id>"),
            (json!({"link": [0, 0, 3, 2]}), "link"),
            (json!({"orb": [0, -1, 6, 6]}), "whole numbers"),
            (json!([1]), "object"),
        ] {
            let e = p(bad).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        let hand = json!({"hello": [0, 0, 6, 2], "orb": [0, 0, 6, 6], "reply": [6, 0, 3, 2]});
        let (kept, bad) = parse_lenient(&hand);
        assert_eq!((kept.len(), bad.len()), (2, 1));
        assert_eq!(parse(&to_json(&kept)).unwrap(), kept);
    }

    #[test]
    fn a_taken_place_gives_the_nearest_free_one() {
        let p = parse(&json!({"orb": [0, 0, 6, 6], "reply": [6, 0, 3, 2]})).unwrap();
        // free there
        assert_eq!(moved(&p, "reply", 8, 8), Some(cell(8, 8, 3, 2)));
        // on the button: pushed to its edge
        assert_eq!(moved(&p, "reply", 5, 3), Some(cell(6, 3, 3, 2)));
        // off the screen: at the border
        assert_eq!(moved(&p, "reply", 40, -9), Some(cell(9, 0, 3, 2)));
        // its own place is not in its way
        assert_eq!(moved(&p, "reply", 7, 1), Some(cell(7, 1, 3, 2)));
        assert_eq!(moved(&p, "nobody", 0, 0), None);
    }

    #[test]
    fn a_full_screen_leaves_it_where_it_was() {
        let p = parse(&json!({"orb": [0, 0, 12, 10], "reply": [0, 10, 12, 2]})).unwrap();
        assert_eq!(moved(&p, "reply", 0, 0), Some(p["reply"]));
        assert_eq!(moved(&p, "orb", 5, 5), Some(p["orb"]));
    }

    #[test]
    fn growing_stops_at_a_neighbour() {
        let p = parse(&json!({"orb": [6, 0, 6, 6], "reply": [0, 0, 3, 2]})).unwrap();
        assert_eq!(resized(&p, "reply", 9, 2), Some(cell(0, 0, 6, 2)));
        assert_eq!(resized(&p, "reply", 2, 99), Some(cell(0, 0, 2, 12)));
        assert_eq!(resized(&p, "reply", -4, 0), Some(cell(0, 0, 2, 2)));
        assert_eq!(resized(&p, "orb", 1, 1), Some(cell(6, 0, 3, 4)));
    }

    #[test]
    fn any_number_of_widgets_stands_apart() {
        for n in 0..=8 {
            for today in [TodaySide::Right, TodaySide::Left] {
                let l = Look { today, ..look(n) };
                let a = arranged(&l);
                sound(&a);
                assert_eq!(a.places.len() + a.no_room.len(), names(&l).len());
                assert_eq!(a.no_room, Vec::<String>::new(), "{n} widgets");
                // tall cards as well
                sound(&from_columns(&l, &|_| 5));
            }
        }
    }

    #[test]
    fn a_new_widget_gets_free_room_and_a_removed_one_gives_it_back() {
        let mut l = look(1);
        l.places = arranged(&l).places;
        let before = l.places.clone();
        l.cards.push(Card::Block("new".into()));
        l.cards.retain(|c| *c != Card::Suggest);
        let a = arranged(&l);
        sound(&a);
        assert!(a.places.contains_key("block:new") && !a.places.contains_key("suggest"));
        assert_eq!(a.places["orb"], before["orb"]);
    }

    #[test]
    fn no_room_is_said() {
        let mut l = look(1);
        l.cards.truncate(1);
        l.places = parse(&json!({"orb": [0, 0, 12, 10], "hello": [0, 10, 12, 2]})).unwrap();
        assert_eq!(arranged(&l).no_room, ["block:b0"]);
        assert!(free(&l.places).is_empty());
    }

    #[test]
    fn the_map_shows_who_is_where() {
        let p = parse(&json!({"orb": [0, 0, 3, 12], "hello": [3, 0, 9, 2]})).unwrap();
        let (rows, legend) = map(&p);
        assert_eq!(rows.len(), 12);
        assert_eq!((&*rows[0], &*rows[2]), ("BBBAAAAAAAAA", "BBB........."));
        assert_eq!(legend["B"], "orb");
        assert_eq!(free(&p), [cell(3, 2, 9, 10)]);
    }
}
