use crate::editor::Editor;

pub(crate) struct Search<T> {
    items: Vec<(T, String)>,
    pub query: String,
    pub editor: Editor,
    pub selected: usize,
    fuzzy: bool,
}

impl<T> Search<T> {
    pub fn new(items: Vec<T>, label: impl Fn(&T) -> String) -> Self {
        Self {
            items: items
                .into_iter()
                .map(|item| {
                    let text = label(&item);
                    (item, text)
                })
                .collect(),
            query: String::new(),
            editor: Editor::default(),
            selected: 0,
            fuzzy: false,
        }
    }

    pub fn fuzzy(mut self) -> Self {
        self.fuzzy = true;
        self
    }

    pub fn extend(&mut self, items: impl IntoIterator<Item = T>, label: impl Fn(&T) -> String) {
        self.items.extend(items.into_iter().map(|item| {
            let rendered = label(&item);
            (item, rendered)
        }));
    }

    pub fn matches(&self) -> impl Iterator<Item = (&T, &str)> {
        let query = self.query.to_lowercase();
        self.items
            .iter()
            .filter(move |(_, text)| {
                let text = text.to_lowercase();
                text.contains(&query) || self.fuzzy && subsequence(&text, &query)
            })
            .map(|(item, text)| (item, text.as_str()))
    }

    pub fn step(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.matches().count().saturating_sub(1));
    }
}

fn subsequence(text: &str, query: &str) -> bool {
    let mut text = text.chars();
    query.chars().all(|needle| text.any(|ch| ch == needle))
}
