#![no_std]

pub trait OptionExt<T> {
    fn contains(&self, needle: &T) -> bool;
}

impl<T: PartialEq> OptionExt<T> for Option<T> {
    fn contains(&self, needle: &T) -> bool {
        self.as_ref() == Some(needle)
    }
}

#[cfg(test)]
mod tests {
    use super::OptionExt;

    #[test]
    fn matches_only_present_keys() {
        assert!(Some("PICTURES").contains(&"PICTURES"));
        assert!(!Some("DOWNLOAD").contains(&"PICTURES"));
        assert!(!None.contains(&"PICTURES"));
    }
}
