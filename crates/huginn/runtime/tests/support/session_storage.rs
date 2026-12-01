use std::path::Path;

pub fn make_db_parent_private(database: &Path) {
    #[cfg(unix)]
    if let Some(parent) = database.parent() {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .expect("temporary database parent must be private");
    }

    #[cfg(not(unix))]
    let _ = database;
}
