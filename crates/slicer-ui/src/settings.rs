//! Building the settings for a slice from files and edits in the window.
//!
//! The order matches the command line tool: defaults, then the settings
//! files one after the other, then the values edited in the side panel,
//! then single `key = value` overrides. The code lives in
//! [`slicer_fdm::project`], so that the command line tool and the server
//! build the settings of a project file the same way.

pub use slicer_fdm::project::{
    CommonSettings, SettingsFile, build_settings, load_settings, parse_overrides,
};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use slicer_profiles::Settings;

    fn file(name: &str, text: &str) -> SettingsFile {
        SettingsFile {
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn later_files_override_earlier_ones() {
        let settings = load_settings(&[
            file("printer.toml", "bed_size_x = 256.0\nlayer_height = 0.28\n"),
            file("process.toml", "layer_height = 0.12\n"),
        ])
        .unwrap();
        assert_eq!(settings.bed_size_x, 256.0);
        assert_eq!(settings.layer_height, 0.12);
        assert_eq!(load_settings(&[]).unwrap(), Settings::default());
    }

    #[test]
    fn errors_name_the_file() {
        let error = load_settings(&[file("bad.toml", "no_such_key = 1\n")]).unwrap_err();
        assert!(error.message.starts_with("bad.toml: "), "{}", error.message);
        assert_eq!(error.context["file"], "bad.toml");
    }

    #[test]
    fn common_values_and_overrides_apply_in_order() {
        let base = Settings::default();
        let mut common = CommonSettings::from_settings(&base);
        common.layer_height = 0.1;
        common.infill_density = 40.0;
        common.wall_loops = 4;
        common.supports = true;
        let settings = build_settings(
            &base,
            &common,
            "# a comment\n\n brim_width = 5 \ninfill_density=20\n",
        )
        .unwrap();
        assert_eq!(settings.layer_height, 0.1);
        assert_eq!(settings.wall_loops, 4);
        assert!(settings.supports);
        assert_eq!(settings.brim_width, 5.0);
        // The override comes last.
        assert_eq!(settings.infill_density, 20.0);
        assert_eq!(CommonSettings::from_settings(&settings).wall_loops, 4);
    }

    #[test]
    fn invalid_values_are_rejected() {
        let base = Settings::default();
        let mut common = CommonSettings::from_settings(&base);
        common.layer_height = 5.0;
        assert_eq!(
            build_settings(&base, &common, "").unwrap_err().code,
            "settings.out_of_range"
        );
        let common = CommonSettings::from_settings(&base);
        assert_eq!(
            build_settings(&base, &common, "layer_height")
                .unwrap_err()
                .code,
            "ui.invalid_override"
        );
        assert_eq!(
            build_settings(&base, &common, "colour = red")
                .unwrap_err()
                .code,
            "settings.unknown_key"
        );
    }
}
