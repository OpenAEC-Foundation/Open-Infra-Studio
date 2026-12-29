use std::collections::{BTreeMap, BTreeSet};

use super::kinds::{Kind, Kinds};
use crate::lang::tr;
use crate::sources::form::Form;

fn same(here: &Kinds, id: &str, kind: &Kind) -> Option<bool> {
    if here.cannot_read(id) { Some(false) } else { here.get(id).map(|known| known.digest() == kind.digest()) }
}

fn under_another_revision<'a>(here: &'a Kinds, name: &str, kind: &Kind) -> Option<&'a Kind> {
    here.iter().find(|known| known.kind == name && known.digest() == kind.digest())
}

fn fits(name: &str, of_the_author: bool, kinds: &[&Kind], here: &Kinds) -> bool {
    let known: Vec<bool> = kinds.iter().filter_map(|kind| under_another_revision(here, name, kind).map(|_| true).or_else(|| same(here, &format!("{name}@{}", kind.revision), kind))).collect();
    let unused = || here.iter().all(|kind| kind.kind != name) && here.unreadable_revisions(name).next().is_none();
    known.iter().all(|same| *same) && (of_the_author || !known.is_empty() || unused())
}

fn revisions(name: &str, kinds: &[&Kind], here: &Kinds) -> Vec<Kind> {
    let mut newest = here.iter().filter(|kind| kind.kind == name).chain(kinds.iter().copied()).map(|kind| kind.revision).chain(here.unreadable_revisions(name)).max().unwrap_or_default();
    kinds.iter().map(|kind| {
        let revision = if same(here, &format!("{name}@{}", kind.revision), kind) != Some(false) {
            kind.revision
        } else if let Some(known) = under_another_revision(here, name, kind) {
            known.revision
        } else {
            newest += 1;
            newest
        };
        Kind { kind: name.to_owned(), revision, ..(*kind).clone() }
    }).collect()
}

fn stands_beside(theirs: &str, ours: &str, author: &str, here: &Kinds) -> String {
    let next = here.iter().filter(|kind| kind.kind == author).map(|kind| kind.revision + 1).max().unwrap_or(1);
    format!("{theirs} · {} {ours}. {} {next}.", tr("deze naam betekent hier al iets anders; de soort van deze bron staat er nu naast als", "this name already means something else here; the kind of this source now stands beside it as"),
        tr("Er is niets overschreven. Is het een andere soort, dan is dit goed zo. Is het jouw verbetering van dezelfde soort, geef haar dan revision", "Nothing was overwritten. If it is another kind, this is fine. If it is your improvement of the same kind, give it revision"))
}

fn improved(theirs: &str, ours: &str) -> String {
    format!("{theirs} · {} {ours}", tr("deze soort is veranderd zonder nieuwe revision; het programma bewaart de verandering als", "this kind changed without a new revision; the program keeps the change as"))
}

pub fn settle(form: &Form, here: &Kinds, before: &[Form]) -> Result<(Form, Vec<String>), String> {
    let mut by_author: BTreeMap<&str, Vec<&Kind>> = BTreeMap::new();
    for kind in form.kinds.iter() {
        by_author.entry(form.name_of_the_author(&kind.kind)).or_default().push(kind);
    }
    let mut earlier: Vec<&Form> = before.iter().filter(|other| other.id == form.id).collect();
    earlier.sort_by_key(|other| (other.revision, other.reading));
    let remembered: BTreeMap<&str, &str> = earlier.iter().flat_map(|other| other.kinds.iter().map(|kind| (other.name_of_the_author(&kind.kind), kind.kind.as_str()))).collect();
    let mut taken: BTreeSet<String> = by_author.keys().filter_map(|author| remembered.get(author)).map(|name| name.to_string()).collect();
    let (mut ids, mut names, mut said) = (BTreeMap::new(), BTreeMap::new(), Vec::new());
    let mut settled = Kinds::default();
    for (author, kinds) in &by_author {
        let name = remembered.get(author).map(|name| name.to_string()).or_else(|| {
            (1u32..).map(|n| if n == 1 { author.to_string() } else { format!("{author}-{n}") })
                .find(|name| !taken.contains(name) && (name == author || !by_author.contains_key(name.as_str())) && fits(name, name == author, kinds, here))
        }).ok_or_else(|| format!("{author} · {}", tr("geen vrije naam voor deze soort", "no free name for this kind")))?;
        taken.insert(name.clone());
        if name != *author {
            names.insert(author.to_string(), name.clone());
        }
        for (theirs, ours) in kinds.iter().zip(revisions(&name, kinds, here)) {
            let written = format!("{author}@{}", theirs.revision);
            if here.get(&ours.id()).is_none() {
                if !remembered.contains_key(author) && written != ours.id() {
                    said.push(stands_beside(&written, &ours.id(), author, here));
                } else if theirs.revision != ours.revision {
                    said.push(improved(&written, &ours.id()));
                }
            }
            ids.insert(theirs.id(), ours.id());
            settled = settled.with(vec![ours])?;
        }
    }
    Ok((form.with_kinds(settled, &ids, names), said))
}
