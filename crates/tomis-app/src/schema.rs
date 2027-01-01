//! Where the descriptions of the app's files are, for editors that can check
//! them. They're made from the types, and kept in `schemas`.

/// The part that's the same for all versions.
const ADDRESS: &str = "https://raw.githubusercontent.com/alumni/tomis/v";

macro_rules! address {
    ($file:literal) => {
        concat!(
            "https://raw.githubusercontent.com/alumni/tomis/v",
            env!("CARGO_PKG_VERSION"),
            "/schemas/",
            $file
        )
    };
}

pub(crate) const SETTINGS: &str = address!("settings.schema.json");
pub(crate) const STATE: &str = address!("state.schema.json");

/// Whether it's the address for the settings of any version of the app.
pub(crate) fn is_for_settings(address: &str) -> bool {
    address.starts_with(ADDRESS) && address.ends_with("/schemas/settings.schema.json")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use schemars::JsonSchema;
    use schemars::generate::SchemaSettings;
    use schemars::transform::{RecursiveTransform, RestrictFormats};
    use serde_json::Value;

    use super::*;
    use crate::settings::Settings;
    use crate::state::State;

    /// Compares it with the file, or writes that if it's asked to.
    fn check<T: JsonSchema>(address: &str) {
        // Editors know this version best.
        let generator = SchemaSettings::draft07()
            .with_transform(RestrictFormats::default())
            // Only for editors, to point out a misspelt name. The app itself
            // skips what it doesn't know, as a newer version may have written it.
            .with_transform(RecursiveTransform(|schema: &mut schemars::Schema| {
                if schema.get("properties").is_some() {
                    schema.insert("additionalProperties".to_owned(), false.into());
                }
            }))
            .into_generator();
        let mut schema = generator.into_root_schema_for::<T>().to_value();
        // The link to this very schema is in the file too.
        schema["properties"]["$schema"] = serde_json::json!({ "type": "string" });
        let (_, file) = address.rsplit_once('/').expect("it has a path");
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schemas")
            .join(file);
        if std::env::var_os("TOMIS_UPDATE_SCHEMAS").is_some() {
            let text = serde_json::to_string_pretty(&schema).expect("it's JSON");
            fs::write(&path, format!("{text}\n")).expect("write the schema");
            return;
        }
        let text = fs::read(&path).expect("read the schema");
        let kept: Value = serde_json::from_slice(&text).expect("it's JSON");
        assert!(
            kept == schema,
            "{file} is out of date. CONTRIBUTING.md says how to update it."
        );
    }

    #[test]
    fn the_schemas_fit_the_types() {
        check::<Settings>(SETTINGS);
        check::<State>(STATE);
    }

    #[test]
    fn addresses_of_other_versions_are_known() {
        assert!(is_for_settings(SETTINGS));
        assert!(!is_for_settings(STATE));
        for (address, expected) in [
            ("v0.1.0/schemas/settings.schema.json", true),
            ("v0.4.0-beta.1/schemas/settings.schema.json", true),
            ("main/schemas/settings.schema.json", false),
        ] {
            let address = format!("https://raw.githubusercontent.com/alumni/tomis/{address}");
            assert_eq!(is_for_settings(&address), expected, "{address}");
        }
    }
}
