pub const APP_NAME: &str = "Nookery";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_is_nookery() {
        assert_eq!(APP_NAME, "Nookery");
    }
}
