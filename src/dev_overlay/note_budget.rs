use std::borrow::Cow;

pub struct NoteBudget {
    pub used: usize,
    pub limit: usize,
}

impl NoteBudget {
    pub fn new(draft: &str, limit: usize) -> Self {
        let text = draft.trim();
        Self {
            used: text.len() - text.matches("\r\n").count(),
            limit,
        }
    }
    pub fn valid(&self) -> bool {
        self.used > 0 && self.used <= self.limit
    }
    pub fn count(&self) -> String {
        format!("{}/{} UTF-8 bytes", self.used, self.limit)
    }
}

pub fn submitted(draft: &str) -> Cow<'_, str> {
    let text = draft.trim();
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn note_budget_matches_shared_adapter_cases() {
        let fixtures: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/overlay-note-budget.json"
        ))
        .unwrap();
        for case in fixtures {
            let draft = case["draft"].as_str().unwrap();
            let budget = NoteBudget::new(draft, case["limit"].as_u64().unwrap() as usize);
            assert_eq!(submitted(draft), case["canonical"].as_str().unwrap());
            assert_eq!(budget.used, case["bytes"].as_u64().unwrap() as usize);
            assert_eq!(budget.valid(), case["valid"].as_bool().unwrap());
        }
        let large = NoteBudget::new(&"é".repeat(4096), 4096);
        assert_eq!(large.used, 8192);
        assert!(!large.valid());
    }
}
