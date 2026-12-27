//! What you are working on: a name, how it stands and notes for each. One line of `projects.txt` apiece.

use crate::gfx::Color;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Idea,
    Working,
    Stuck,
    Paused,
    Done,
}

/// In the order that a click on the symbol goes through.
pub const ALL: [(Status, char, &str, Color); 5] = [
    (Status::Idea, '\u{EA80}', "Idea", 0xffbf8bff),
    (Status::Working, '\u{E768}', "Working", 0xff0a84ff),
    (Status::Stuck, '\u{E7BA}', "Stuck", 0xffff9f0a),
    (Status::Paused, '\u{E769}', "Paused", 0xff8e8e93),
    (Status::Done, '\u{E73E}', "Done", 0xff30d158),
];

impl Status {
    pub fn look(self) -> (Status, char, &'static str, Color) {
        ALL[self as usize]
    }
    pub fn next(self) -> Status {
        ALL[(self as usize + 1) % ALL.len()].0
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Project {
    pub name: String,
    pub status: Status,
    pub note: String,
}

impl Project {
    pub fn empty(&self) -> bool {
        self.name.trim().is_empty() && self.note.trim().is_empty()
    }
    /// What a block says under the name.
    pub fn line(&self) -> &str {
        self.note.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")
    }
}

fn pack(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "")
}

fn unpack(s: &str) -> String {
    let (mut o, mut i) = (String::new(), s.chars());
    while let Some(c) = i.next() {
        o.push(if c != '\\' { c } else { match i.next() { Some('n') => '\n', Some('t') => '\t', Some(c) => c, None => '\\' } });
    }
    o
}

pub fn read(text: &str) -> Vec<Project> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let (s, name) = (f.next()?, f.next()?);
            // A word this version doesn't know must not cost anybody a project.
            let status = ALL.iter().find(|a| a.2 == s).map_or(Status::Idea, |a| a.0);
            Some(Project { name: unpack(name), status, note: unpack(f.next().unwrap_or("")) })
        })
        .collect()
}

pub fn write(all: &[Project]) -> String {
    all.iter().filter(|p| !p.empty()).map(|p| format!("{}\t{}\t{}", p.status.look().2, pack(&p.name), pack(&p.note))).collect::<Vec<_>>().join("\n")
}

/// "2 working, 1 stuck"
pub fn tally(all: &[Project]) -> String {
    ALL.iter().filter_map(|a| Some((all.iter().filter(|p| p.status == a.0).count(), a.2)).filter(|n| n.0 > 0)).map(|(n, s)| format!("{n} {}", s.to_lowercase())).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comes_back_as_it_was() {
        let p = |name: &str, status, note: &str| Project { name: name.into(), status, note: note.into() };
        let v = vec![p("Notch", Status::Working, "one\n\ntwo\tC:\\new\\table"), p("", Status::Done, "only a note \\"), p("Ünï 🚀", Status::Stuck, "")];
        assert_eq!(read(&write(&v)), v);
        assert_eq!(write(&[p(" ", Status::Idea, "\n")]), "");
        assert_eq!(read("rubbish\n\nLater\tKept\tnote"), vec![p("Kept", Status::Idea, "note")]);
    }

    #[test]
    fn table_and_order_agree() {
        for (i, a) in ALL.iter().enumerate() {
            assert_eq!(a.0 as usize, i);
        }
        let mut s = Status::Idea;
        (0..5).for_each(|_| s = s.next());
        assert_eq!(s, Status::Idea);
        let v = read("Working\ta\t\nStuck\tb\t\nWorking\tc\t\n \u{20}x  first\n");
        assert_eq!(tally(&v), "2 working, 1 stuck");
        assert_eq!(read("Idea\ta\t\\n  \\n  first \\nsecond")[0].line(), "first");
    }
}
