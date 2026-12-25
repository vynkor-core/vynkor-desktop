//! The compiled Slint window and how the theme and the look reach it.

slint::include_modules!();

mod apply {
    use super::*;
    use slint::ComponentHandle;

    macro_rules! set_tokens {
        ($g:expr, $name:expr, $c:expr, [$(($kebab:literal, $setter:ident)),* $(,)?]) => {
            match $name {
                $($kebab => $g.$setter($c),)*
                other => tracing::warn!(token = other, "no slint property for theme token"),
            }
        };
    }

    pub fn apply_appearance(window: &AppWindow, (palette, look): &(theme::Palette, theme::Look)) {
        apply_palette(window, &crate::look::effective_palette(palette, look));
        apply_look(window, &crate::look::look_values(look));
    }

    pub fn apply_look(window: &AppWindow, v: &crate::look::LookValues) {
        crate::blocks_view::remember_look(v);
        let g = window.global::<Look>();
        g.set_preset(v.preset.as_str().into());
        g.set_text_scale(v.text_scale);
        g.set_density(v.density.as_str().into());
        g.set_radius(v.radius);
        g.set_text_display(v.text_display);
        g.set_text_title(v.text_title);
        g.set_text_heading(v.text_heading);
        g.set_text_body(v.text_body);
        g.set_text_small(v.text_small);
        g.set_text_caption(v.text_caption);
        g.set_pad(v.pad);
        g.set_row(v.row);
        g.set_r_sheet(v.r_sheet);
        g.set_r_card(v.r_card);
        g.set_r_tile(v.r_tile);
        g.set_r_chip(v.r_chip);
        g.set_nav(v.nav.as_str().into());
        g.set_home_layout(v.home_layout.as_str().into());
        g.set_today(v.today.as_str().into());
        g.set_orb(v.orb.as_str().into());
        let cards: Vec<slint::SharedString> = v.cards.iter().map(|c| c.as_str().into()).collect();
        g.set_cards(slint::ModelRc::new(slint::VecModel::from(cards)));
        window
            .global::<HomeGrid>()
            .set_places(v.places.as_str().into());
        g.set_anim(v.anim_ms);
        g.set_sounds(v.sounds);
        crate::sound::set_enabled(v.sounds);
    }

    pub fn apply_palette(window: &AppWindow, palette: &theme::Palette) {
        let g = window.global::<Theme>();
        g.set_dark(palette.dark_active);
        crate::blocks_view::remember_palette(
            palette.dark_active,
            &crate::palette::tokens_for_slint(palette.active()),
        );
        for (name, c) in crate::palette::tokens_for_slint(palette.active()) {
            let c = slint::Color::from_rgb_u8(c.0, c.1, c.2);
            set_tokens!(
                g,
                name.as_str(),
                c,
                [
                    ("primary", set_primary),
                    ("on-primary", set_on_primary),
                    ("primary-container", set_primary_container),
                    ("on-primary-container", set_on_primary_container),
                    ("secondary", set_secondary),
                    ("on-secondary", set_on_secondary),
                    ("secondary-container", set_secondary_container),
                    ("on-secondary-container", set_on_secondary_container),
                    ("tertiary", set_tertiary),
                    ("on-tertiary", set_on_tertiary),
                    ("tertiary-container", set_tertiary_container),
                    ("on-tertiary-container", set_on_tertiary_container),
                    ("error", set_error),
                    ("on-error", set_on_error),
                    ("surface", set_surface),
                    ("on-surface", set_on_surface),
                    ("surface-variant", set_surface_variant),
                    ("on-surface-variant", set_on_surface_variant),
                    ("surface-container-lowest", set_surface_container_lowest),
                    ("surface-container-low", set_surface_container_low),
                    ("surface-container", set_surface_container),
                    ("surface-container-high", set_surface_container_high),
                    ("surface-container-highest", set_surface_container_highest),
                    ("outline", set_outline),
                    ("outline-variant", set_outline_variant),
                    ("background", set_background),
                    ("on-background", set_on_background),
                ]
            );
        }
    }
}
pub use apply::{apply_appearance, apply_look, apply_palette};

/// the seed picker's colors, as Slint rows
pub fn swatches() -> Vec<Swatch> {
    crate::settings::SWATCHES
        .iter()
        .map(|hex| {
            let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
            Swatch {
                name: (*hex).into(),
                color: slint::Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8),
            }
        })
        .collect()
}

/// errors in words: the `Humanize` global asks `humanize_error`
pub fn wire_humanize(w: &AppWindow) {
    use crate::humanize::{humanize_error, Kind};
    let h = w.global::<Humanize>();
    // a known kind names itself; for the rest the screen's own title fits better
    h.on_title(|raw| {
        let e = humanize_error(&raw);
        match e.kind {
            Kind::Plain | Kind::Other => "".into(),
            _ => e.title.into(),
        }
    });
    h.on_text(|raw| humanize_error(&raw).text.into());
    h.on_detail(|raw| humanize_error(&raw).detail.into());
}

/// bring `model` to `new` with the fewest row changes, so the list keeps the rows it
/// already shows (no flicker, no replayed animations). Rows up to the first one that
/// is not `same` (the same item, maybe with new text) are updated in place; from
/// there on they are removed and the rest of `new` is pushed, so a changed item is a
/// new row and animates in.
pub fn sync_model<T: Clone + PartialEq + 'static>(
    model: &slint::VecModel<T>,
    new: Vec<T>,
    same: impl Fn(&T, &T) -> bool,
) {
    use slint::Model;
    let keep = (0..model.row_count().min(new.len()))
        .take_while(|&i| model.row_data(i).is_some_and(|old| same(&old, &new[i])))
        .count();
    while model.row_count() > keep {
        model.remove(model.row_count() - 1);
    }
    for (i, row) in new.into_iter().enumerate() {
        if i < keep {
            if model.row_data(i).as_ref() != Some(&row) {
                model.set_row_data(i, row);
            }
        } else {
            model.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{Model, VecModel};

    fn rows(m: &VecModel<(i32, &'static str)>) -> Vec<(i32, &'static str)> {
        m.iter().collect()
    }

    #[test]
    fn sync_updates_in_place_pushes_and_replaces_from_first_change() {
        let same = |a: &(i32, &str), b: &(i32, &str)| a.0 == b.0;
        let m = VecModel::from(vec![(0, "hi"), (2, "")]);
        // the thinking row becomes an answer: a new row from there on
        sync_model(&m, vec![(0, "hi"), (1, "hello")], same);
        assert_eq!(rows(&m), vec![(0, "hi"), (1, "hello")]);
        // same kinds, new text: in place
        sync_model(&m, vec![(0, "hi!"), (1, "hello"), (0, "more")], same);
        assert_eq!(rows(&m), vec![(0, "hi!"), (1, "hello"), (0, "more")]);
        sync_model(&m, vec![], same);
        assert_eq!(m.row_count(), 0);
    }
}
