// The Android project of the phone app keeps no backup of the app files
// (docs/design-phone.md, section 20.1): the key of a debug build and the
// list of computers. `tauri android init` writes the project in
// `gen/android` (git ignores it), so `build.rs` changes its manifest at each
// build of the app, when `TAURI_ANDROID_PROJECT_PATH` names the project.
// `src/lib.rs` includes this file too, so that a host test checks the
// change.

/// The name of the file of the data extraction rules, in `res/xml/`.
pub const RULES_NAME: &str = "aichatrooms_no_backup";

/// The data extraction rules of Android 12 and later: no file of the app
/// goes into a cloud backup or to another device.
pub const RULES_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- Written by build.rs of the phone app (docs/design-phone.md, section 20.1). -->
<data-extraction-rules>
    <cloud-backup>
        <exclude domain="root" path="." />
        <exclude domain="file" path="." />
        <exclude domain="database" path="." />
        <exclude domain="sharedpref" path="." />
        <exclude domain="external" path="." />
    </cloud-backup>
    <device-transfer>
        <exclude domain="root" path="." />
        <exclude domain="file" path="." />
        <exclude domain="database" path="." />
        <exclude domain="sharedpref" path="." />
        <exclude domain="external" path="." />
    </device-transfer>
</data-extraction-rules>
"#;

/// The attributes that the `<application` tag gets.
pub const NO_BACKUP_ATTRIBUTES: [(&str, &str); 3] = [
    ("android:allowBackup", "false"),
    ("android:fullBackupContent", "false"),
    ("android:dataExtractionRules", "@xml/aichatrooms_no_backup"),
];

/// The manifest with the attributes of [`NO_BACKUP_ATTRIBUTES`] on its
/// `<application` tag. An attribute that is there with another value gets
/// this value. `None` when the manifest has no `<application` tag.
pub fn no_backup_manifest(manifest: &str) -> Option<String> {
    let start = manifest.find("<application")?;
    let open_end = start + "<application".len();
    let close = manifest.get(open_end..)?.find('>')? + open_end;
    let mut tag = manifest.get(open_end..close)?.to_owned();
    for (name, value) in NO_BACKUP_ATTRIBUTES {
        let wanted = format!("{name}=\"{value}\"");
        let key = format!("{name}=\"");
        if let Some(at) = tag.find(&key) {
            let value_start = at + key.len();
            let value_end = tag.get(value_start..)?.find('"')? + value_start;
            tag.replace_range(at..=value_end, &wanted);
        } else {
            tag.insert_str(0, &format!("\n        {wanted}"));
        }
    }
    let mut out = String::with_capacity(manifest.len() + 200);
    out.push_str(manifest.get(..open_end)?);
    out.push_str(&tag);
    out.push_str(manifest.get(close..)?);
    Some(out)
}

/// The `<application` tag of `manifest` has each attribute of
/// [`NO_BACKUP_ATTRIBUTES`] with its value, one time.
pub fn has_no_backup(manifest: &str) -> bool {
    let Some(start) = manifest.find("<application") else {
        return false;
    };
    let Some(tag) = manifest
        .get(start..)
        .and_then(|rest| rest.find('>').and_then(|end| rest.get(..end)))
    else {
        return false;
    };
    NO_BACKUP_ATTRIBUTES.iter().all(|(name, value)| {
        tag.matches(&format!("{name}=\"")).count() == 1
            && tag.contains(&format!("{name}=\"{value}\""))
    })
}
