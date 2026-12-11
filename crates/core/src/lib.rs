pub mod claims;
pub mod journal;
pub mod json_file;
pub mod layout_ops;
pub mod model;
pub mod paths;

pub const APP_NAME: &str = "Nookery";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_is_nookery() {
        assert_eq!(APP_NAME, "Nookery");
    }
}
