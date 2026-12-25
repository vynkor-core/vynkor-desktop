//! the device rows onto the window.
//!
//! The window is refreshed many times a second. A new list model would throw the
//! buttons away between a press and its release, and no click would ever land,
//! so rows are changed in place and only when something differs.

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::devices::{grant_label, CloudRow, DeviceRow, GRANTS};
use crate::ui::{AppWindow, CloudItem, DeviceItem, DevicesState};

pub fn show_rows(w: &AppWindow, rows: &[DeviceRow], unix: u64) {
    let st = w.global::<DevicesState>();
    let shown = st.get_rows();
    let same_devices = shown.row_count() == rows.len()
        && shown.iter().zip(rows).all(|(a, b)| a.id == b.id.as_str());
    if !same_devices {
        let items: Vec<DeviceItem> = rows.iter().map(|r| item(r, unix)).collect();
        st.set_rows(ModelRc::new(VecModel::from(items)));
        return;
    }
    for (i, (old, row)) in shown.iter().zip(rows).enumerate() {
        let new = item(row, unix);
        if !same(&old, &new) {
            shown.set_row_data(i, new);
        }
    }
}

pub fn show_cloud(w: &AppWindow, rows: &[CloudRow], unix: u64) {
    let st = w.global::<DevicesState>();
    let new: Vec<CloudItem> = rows
        .iter()
        .map(|r| CloudItem {
            name: r.name.as_str().into(),
            server: r.server,
            online: r.online,
            state_text: r.state_text(unix).into(),
            about: r.about().into(),
        })
        .collect();
    let shown = st.get_cloud();
    if shown.row_count() != new.len() {
        st.set_cloud(ModelRc::new(VecModel::from(new)));
        return;
    }
    for (i, item) in new.into_iter().enumerate() {
        if shown.row_data(i).as_ref() != Some(&item) {
            shown.set_row_data(i, item);
        }
    }
}

fn item(r: &DeviceRow, unix: u64) -> DeviceItem {
    let (state, state_text) = r.state(unix);
    let grants: Vec<SharedString> = r.grants.iter().map(|g| grant_label(g).into()).collect();
    let perms: Vec<bool> = GRANTS
        .iter()
        .map(|g| r.grants.iter().any(|x| x == g))
        .collect();
    DeviceItem {
        id: r.id.as_str().into(),
        name: r.name.as_str().into(),
        status: r.status.as_str().into(),
        state: state.into(),
        state_text: state_text.into(),
        system: r.system().into(),
        origin: r.origin().into(),
        preset: r.preset().into(),
        grants: ModelRc::new(VecModel::from(grants)),
        perms: ModelRc::new(VecModel::from(perms)),
    }
}

/// models compare by address, so their contents are compared here
fn same(a: &DeviceItem, b: &DeviceItem) -> bool {
    a.name == b.name
        && a.status == b.status
        && a.state == b.state
        && a.state_text == b.state_text
        && a.system == b.system
        && a.origin == b.origin
        && a.preset == b.preset
        && a.grants.iter().eq(b.grants.iter())
        && a.perms.iter().eq(b.perms.iter())
}
