// `lumina-server move-library OLD NEW`: a library's files were copied to another folder (a disk of their own),
// and the database follows them there, into the library already at NEW if there is one. Every rating, tag,
// person, album and caption stays on its photo (the rows move, they aren't made again); what the server keeps
// per library (roles, the admin page's settings, the kept lists) follows too.
use crate::accounts::Role;
use crate::settings;
use lumina_core::libraries;
use rusqlite::{params, Connection};
use std::path::Path;

#[derive(Debug, Default)]
pub struct Moved {
    pub photos: usize,
    // Rows whose file was gone before the move too (kept, as a scan keeps them)
    pub already_gone: usize,
    // Into a library that was at NEW already
    pub merged: bool,
    pub roles: Vec<String>,
}

// The photos of the library at `old` whose file is there but not under `new` at the same place: the copy isn't
// complete. At most `limit` of them, and how many there are.
pub fn not_copied(conn: &Connection, id: i64, new_root: &str, limit: usize) -> Result<(Vec<String>, usize, usize), String> {
    let mut stmt = conn
        .prepare("SELECT current_path, rel_path FROM photos WHERE library_id = ?1 AND rel_path IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let base = Path::new(new_root);
    let (mut missing, mut count, mut gone) = (Vec::new(), 0, 0);
    for (current, rel) in rows {
        if base.join(&rel).exists() {
            continue;
        }
        if !Path::new(&current).exists() {
            gone += 1;
            continue;
        }
        count += 1;
        if missing.len() < limit {
            missing.push(rel);
        }
    }
    Ok((missing, count, gone))
}

pub fn move_library(conn: &mut Connection, data_dir: &Path, old_root: &str, new_root: &str) -> Result<Moved, String> {
    let (old_root, new_root) = (libraries::normalize_root(old_root), libraries::normalize_root(new_root));
    if settings::same_root(&old_root, &new_root) {
        return Err("The old and the new folder are the same".to_string());
    }
    if !Path::new(&new_root).is_dir() {
        return Err(format!("{new_root} isn't a folder: copy the library there first"));
    }
    let all = libraries::list(conn)?;
    let old = all
        .iter()
        .find(|l| settings::same_root(&l.root, &old_root))
        .ok_or_else(|| format!("There is no library at {old_root} (see `lumina-server libraries`)"))?;
    let target = all.iter().find(|l| settings::same_root(&l.root, &new_root)).map(|l| l.id);
    let (missing, count, already_gone) = not_copied(conn, old.id, &new_root, 10)?;
    if count > 0 {
        return Err(format!(
            "{count} of the library's files aren't under {new_root} yet, for example:\n  {}\nNothing was changed: copy them first.",
            missing.join("\n  ")
        ));
    }

    // Roles per library: into a library that's there already, each user keeps the higher of what they had on
    // either (an override, else their default role), so nobody loses access. Said out loud: it can widen it.
    let mut roles = Vec::new();
    if let Some(target) = target {
        let users: Vec<(i64, String, String)> = {
            let mut stmt = conn.prepare("SELECT id, name, COALESCE(role, 'viewer') FROM users").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
            rows.flatten().collect()
        };
        let override_on = |library: i64, user: i64| -> Option<Role> {
            conn.query_row("SELECT role FROM library_roles WHERE library_id = ?1 AND user_id = ?2", params![library, user], |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .and_then(|t| Role::parse(&t).ok())
        };
        let mut changes: Vec<(i64, Option<Role>)> = Vec::new();
        for (user, name, default) in &users {
            let default = Role::parse(default).unwrap_or(Role::Viewer);
            let (on_old, on_target) = (override_on(old.id, *user), override_on(target, *user));
            if on_old.is_none() && on_target.is_none() {
                continue;
            }
            let joined = on_old.unwrap_or(default).max(on_target.unwrap_or(default));
            let wanted = (joined != default).then_some(joined);
            if wanted != on_target {
                changes.push((*user, wanted));
            }
            roles.push(format!(
                "{name}: {} on {}, {} on {} -> {} on {new_root}",
                on_old.unwrap_or(default).as_str(),
                old.root,
                on_target.unwrap_or(default).as_str(),
                new_root,
                joined.as_str()
            ));
        }
        for (user, wanted) in changes {
            match wanted {
                Some(role) => conn.execute(
                    "INSERT OR REPLACE INTO library_roles (library_id, user_id, role) VALUES (?1, ?2, ?3)",
                    params![target, user, role.as_str()],
                ),
                None => conn.execute("DELETE FROM library_roles WHERE library_id = ?1 AND user_id = ?2", params![target, user]),
            }
            .map_err(|e| e.to_string())?;
        }
    }

    let photos = libraries::relocate_or_merge(conn, old.id, &new_root)?;
    if target.is_some() {
        conn.execute("DELETE FROM library_roles WHERE library_id = ?1", [old.id]).map_err(|e| e.to_string())?;
    }

    follow_in_settings(data_dir, &old_root, &new_root)?;
    Ok(Moved { photos, already_gone, merged: target.is_some(), roles })
}

// The admin page's saved settings name libraries by their root (uploads look for theirs that way): where they name
// the old one, they name the new one. Only what was saved changes, so the configuration file's list still counts.
fn follow_in_settings(data_dir: &Path, old_root: &str, new_root: &str) -> Result<(), String> {
    let file = data_dir.join(settings::FILE);
    if !file.exists() {
        return Ok(());
    }
    let mut saved = settings::load_saved(data_dir);
    let swap = |root: &String| if settings::same_root(root, old_root) { new_root.to_string() } else { root.clone() };
    if let Some(list) = &saved.libraries {
        let mut next: Vec<String> = Vec::new();
        for root in list.iter().map(swap) {
            if !next.iter().any(|r| settings::same_root(r, &root)) {
                next.push(root);
            }
        }
        saved.libraries = Some(next);
    }
    saved.removed_libraries.retain(|r| !settings::same_root(r, old_root));
    saved.upload_library = saved.upload_library.as_ref().map(swap);
    let text = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
    let part = file.with_extension("json.part");
    std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, &file)).map_err(|e| format!("Can't save {}: {e}", file.display()))
}

// The kept lists (listing-state/) of a root that's gone: the server makes the new one's on start
pub fn forget_listing_state(data_dir: &Path, root: &str) {
    let _ = std::fs::remove_file(data_dir.join("listing-state").join(format!("{}.json", crate::listing::root_mark(root))));
}
