//! Which games the grid shows: the hidden category, the category filter and the search.

use crate::library::Game;

/// Games in this category stay out of the grid, the search and the category list until asked for.
pub const HIDDEN_CATEGORY: &str = "Horror";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Category {
    #[default]
    All,
    Named(String),
    Uncategorized,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub query: String,
    pub category: Category,
    pub show_hidden: bool,
}

pub fn is_hidden(game: &Game) -> bool {
    in_category(game, HIDDEN_CATEGORY)
}

fn in_category(game: &Game, name: &str) -> bool {
    game.categories.iter().any(|c| c.to_lowercase() == name.to_lowercase())
}

impl Filter {
    /// Whether `game` may appear at all, whatever the search and category say.
    pub fn allows(&self, game: &Game) -> bool {
        self.show_hidden || !is_hidden(game)
    }

    /// Indices into `games` to show: in their own order, or best match first while searching.
    pub fn apply(&self, games: &[Game]) -> Vec<usize> {
        let query = Query::new(&self.query);
        let mut hits: Vec<(u8, usize)> = games
            .iter()
            .enumerate()
            .filter(|(_, g)| self.allows(g))
            .filter(|(_, g)| match &self.category {
                Category::All => true,
                Category::Named(name) => in_category(g, name),
                Category::Uncategorized => g.categories.is_empty(),
            })
            .filter_map(|(i, g)| Some((query.rank(&g.name)?, i)))
            .collect();
        hits.sort(); // Ties keep the library's order, since the index comes second.
        hits.into_iter().map(|(_, i)| i).collect()
    }

    /// The categories to offer: `All`, each one that allowed games use, then `Uncategorized` when
    /// that differs from `All`. Just `All` means there's nothing to filter by.
    pub fn categories(&self, games: &[Game]) -> Vec<Category> {
        let allowed = || games.iter().filter(|g| self.allows(g));
        let mut names: Vec<&String> = allowed().flat_map(|g| &g.categories).collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup_by_key(|n| n.to_lowercase());
        let mut categories = vec![Category::All];
        categories.extend(names.into_iter().cloned().map(Category::Named));
        if categories.len() > 1 && allowed().any(|g| g.categories.is_empty()) {
            categories.push(Category::Uncategorized);
        }
        categories
    }
}

/// A search: every word must occur in the name, ignoring case, punctuation and word order.
struct Query {
    words: Vec<String>,
    joined: String,
}

impl Query {
    fn new(query: &str) -> Query {
        let words = words(query);
        Query { joined: words.concat(), words }
    }

    /// How well `name` matches (lower is better), or `None` when it doesn't.
    fn rank(&self, name: &str) -> Option<u8> {
        let name = words(name);
        let joined = name.concat();
        if joined.starts_with(&self.joined) {
            return Some(0);
        }
        if self.words.iter().all(|w| name.iter().any(|n| n.starts_with(w.as_str()))) {
            return Some(1);
        }
        // `joined` also finds words run together: "paperdynasty", "re2" for "RE 2".
        let found = self.words.iter().all(|w| name.iter().any(|n| n.contains(w.as_str()))) || joined.contains(&self.joined);
        found.then_some(2)
    }
}

/// Lowercase runs of letters and digits; apostrophes vanish so "baldurs" finds "Baldur's".
fn words(text: &str) -> Vec<String> {
    let text: String = text.chars().filter(|c| !matches!(c, '\'' | '’')).collect();
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(name: &str, categories: &[&str]) -> Game {
        Game {
            slug: name.to_lowercase().replace(' ', "-"),
            name: name.into(),
            categories: categories.iter().map(|c| c.to_string()).collect(),
            ..Game::default()
        }
    }

    fn library() -> Vec<Game> {
        vec![
            game("Captain's Lantern", &["Puzzle"]),
            game("Iron Harbor 2", &["Strategy", "Co-op"]),
            game("Moss & Mortar", &[]),
            game("Night Harbor", &["horror", "Puzzle"]),
            game("Harbor Lights", &["Puzzle"]),
            game("Ёлка", &[]),
        ]
    }

    fn names(filter: &Filter) -> Vec<String> {
        let games = library();
        filter.apply(&games).into_iter().map(|i| games[i].name.clone()).collect()
    }

    fn search(query: &str) -> Vec<String> {
        names(&Filter { query: query.into(), ..Filter::default() })
    }

    #[test]
    fn hidden_games_need_the_toggle_even_in_search_and_their_category() {
        assert_eq!(names(&Filter::default()).len(), 5);
        assert!(search("night").is_empty());
        let category = Category::Named("Horror".into());
        assert!(names(&Filter { category: category.clone(), ..Filter::default() }).is_empty());
        assert_eq!(names(&Filter { category, show_hidden: true, ..Filter::default() }), ["Night Harbor"]);
        assert_eq!(names(&Filter { query: "night".into(), show_hidden: true, ..Filter::default() }), ["Night Harbor"]);
    }

    #[test]
    fn the_category_list_reveals_hidden_ones_only_with_the_toggle() {
        let named = |n: &str| Category::Named(n.into());
        let mut filter = Filter::default();
        assert_eq!(
            filter.categories(&library()),
            [Category::All, named("Co-op"), named("Puzzle"), named("Strategy"), Category::Uncategorized]
        );
        filter.show_hidden = true;
        assert!(filter.categories(&library()).contains(&named("horror")));
        assert_eq!(filter.categories(&[game("Solo", &[])]), [Category::All]);
    }

    #[test]
    fn category_and_search_combine() {
        let filter = Filter { query: "harbor".into(), category: Category::Named("puzzle".into()), ..Filter::default() };
        assert_eq!(names(&filter), ["Harbor Lights"]);
        assert_eq!(names(&Filter { category: Category::Uncategorized, ..Filter::default() }), ["Moss & Mortar", "Ёлка"]);
    }

    #[test]
    fn search_ignores_case_punctuation_and_word_order() {
        assert_eq!(search("CAPTAINS"), ["Captain's Lantern"]);
        assert_eq!(search("mortar moss"), ["Moss & Mortar"]);
        assert_eq!(search("ironharbor"), ["Iron Harbor 2"]);
        assert_eq!(search("ёл"), ["Ёлка"]);
        assert_eq!(search("  ").len(), 5);
        assert!(search("harbor zzz").is_empty());
    }

    #[test]
    fn better_matches_come_first() {
        assert_eq!(search("harbor"), ["Harbor Lights", "Iron Harbor 2"]);
        // "or" starts no word here, so every game with it inside ties and keeps the library's order.
        assert_eq!(search("rbor"), ["Iron Harbor 2", "Harbor Lights"]);
    }
}
