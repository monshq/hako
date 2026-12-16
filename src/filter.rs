//! Which games the grid shows: the category and the search.

use crate::library::Game;

/// What games without a category are in. A config may also name it.
pub const GENERAL: &str = "General";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Category {
    /// Games without a category. The default, so the others show only when asked for.
    #[default]
    General,
    Named(String),
    All,
}

impl Category {
    pub fn label(&self) -> &str {
        match self {
            Category::General => GENERAL,
            Category::Named(name) => name,
            Category::All => "All",
        }
    }

    pub fn contains(&self, game: &Game) -> bool {
        let named = |name: &str| game.categories.iter().any(|c| same(c, name));
        match self {
            Category::General => game.categories.is_empty() || named(GENERAL),
            Category::Named(name) => named(name),
            Category::All => true,
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The categories to offer: General, each one that games name, then All.
pub fn categories(games: &[Game]) -> Vec<Category> {
    let mut names: Vec<&String> = games.iter().flat_map(|g| &g.categories).filter(|c| !same(c, GENERAL)).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| same(a, b));
    let named = names.into_iter().cloned().map(Category::Named);
    std::iter::once(Category::General).chain(named).chain([Category::All]).collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub query: String,
    pub category: Category,
}

impl Filter {
    /// Indices into `games` to show: in their own order, or best match first while searching.
    pub fn apply(&self, games: &[Game]) -> Vec<usize> {
        let query = Query::new(&self.query);
        let mut hits: Vec<(u8, usize)> = games
            .iter()
            .enumerate()
            .filter(|(_, g)| self.category.contains(g))
            .filter_map(|(i, g)| Some((query.rank(&g.name)?, i)))
            .collect();
        hits.sort(); // Ties keep the library's order, since the index comes second.
        hits.into_iter().map(|(_, i)| i).collect()
    }
}

/// Whether two titles are the same but for case, punctuation and trademark signs.
pub fn same_title(a: &str, b: &str) -> bool {
    let plain = |t: &str| words(&t.replace(['™', '®', '©'], ""));
    plain(a) == plain(b)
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
        names(&Filter { query: query.into(), category: Category::All })
    }

    fn in_category(name: &str) -> Filter {
        Filter { category: Category::Named(name.into()), ..Filter::default() }
    }

    #[test]
    fn other_categories_stay_out_of_the_default_one_even_in_search() {
        assert_eq!(names(&Filter::default()), ["Moss & Mortar", "Ёлка"]);
        assert!(names(&Filter { query: "night".into(), ..Filter::default() }).is_empty());
        assert_eq!(search("night"), ["Night Harbor"], "All includes every category");
        assert_eq!(names(&in_category("Horror")), ["Night Harbor"], "whatever the case");
    }

    #[test]
    fn the_list_is_general_then_each_name_once_then_all() {
        let mut games = library();
        games.push(game("Plain", &["general", "puzzle"]));
        let list = categories(&games);
        let labels: Vec<_> = list.iter().map(Category::label).collect();
        assert_eq!(labels, ["General", "Co-op", "horror", "Puzzle", "Strategy", "All"]);
        assert!(Category::General.contains(&games[6]), "a config can name General itself");
        assert_eq!(categories(&[]), [Category::General, Category::All]);
    }

    #[test]
    fn category_and_search_combine() {
        assert_eq!(names(&Filter { query: "lights".into(), ..in_category("puzzle") }), ["Harbor Lights"]);
        assert!(names(&Filter { query: "iron".into(), ..in_category("puzzle") }).is_empty());
    }

    #[test]
    fn search_ignores_case_punctuation_and_word_order() {
        assert_eq!(search("CAPTAINS"), ["Captain's Lantern"]);
        assert_eq!(search("mortar moss"), ["Moss & Mortar"]);
        assert_eq!(search("ironharbor"), ["Iron Harbor 2"]);
        assert_eq!(search("ёл"), ["Ёлка"]);
        assert_eq!(search("  ").len(), 6);
        assert!(search("harbor zzz").is_empty());
    }

    #[test]
    fn better_matches_come_first() {
        assert_eq!(search("harbor"), ["Harbor Lights", "Iron Harbor 2", "Night Harbor"]);
        // "or" starts no word here, so every game with it inside ties and keeps the library's order.
        assert_eq!(search("rbor"), ["Iron Harbor 2", "Night Harbor", "Harbor Lights"]);
    }
}
