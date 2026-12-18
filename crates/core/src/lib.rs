pub mod appearance;
pub mod claims;
pub mod clicks;
pub mod drops;
pub mod items;
pub mod journal;
pub mod json_file;
pub mod layout_ops;
pub mod model;
pub mod paths;
pub mod placements;
pub mod release;
pub mod rules;
pub mod setups;
pub mod snapping;
pub mod stats;
pub mod tidy;
pub mod view;
pub mod wallpaper;
pub mod words;

pub const APP_NAME: &str = "Nookery";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_is_nookery() {
        assert_eq!(APP_NAME, "Nookery");
    }
}
