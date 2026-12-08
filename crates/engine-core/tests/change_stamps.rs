//! Change stamps (ADR-0077), from the vendored hecs: every way of handing
//! out a component mutably, or writing one, gives its column and the rows
//! it reached a fresh stamp; every change to which entities an archetype
//! holds gives it a fresh structure stamp; reading changes nothing.

use engine_core::hecs::{self, World};

#[derive(Debug, PartialEq)]
struct A(u32);
#[derive(Debug, PartialEq)]
struct B(u32);

/// The stamps of the archetype holding `(A, B)`: its structure, A's and
/// B's columns, and A's rows.
#[derive(Debug, PartialEq)]
struct Stamps {
    structure: u64,
    a: u64,
    b: u64,
    a_rows: Vec<u64>,
}

fn stamps(world: &World) -> Stamps {
    let archetype = world
        .archetypes()
        .find(|a| a.has::<A>() && a.has::<B>())
        .unwrap();
    Stamps {
        structure: archetype.structure_stamp(),
        a: archetype.change_stamp::<A>().unwrap(),
        b: archetype.change_stamp::<B>().unwrap(),
        a_rows: archetype.row_change_stamps::<A>().unwrap().collect(),
    }
}

/// A way of writing to (or reading) the world, by name.
type Access = (&'static str, fn(&mut World, hecs::Entity));

/// Two entities in one archetype; the first is the one written.
fn world() -> (World, hecs::Entity) {
    let mut world = World::new();
    let e = world.spawn((A(1), B(2)));
    world.spawn((A(3), B(4)));
    (world, e)
}

#[test]
fn reading_changes_nothing() {
    let (mut world, e) = world();
    let before = stamps(&world);
    assert_eq!(world.get::<&A>(e).unwrap().0, 1);
    assert_eq!(world.query::<(&A, &B)>().iter().count(), 2);
    assert_eq!(world.query_mut::<(&A, &B)>().into_iter().count(), 2);
    assert_eq!(world.query_one_mut::<&A>(e).unwrap().0, 1);
    let archetype = world.archetypes().find(|a| a.has::<A>()).unwrap();
    assert_eq!(archetype.get::<&A>().unwrap().len(), 2);
    assert_eq!(world.entity(e).unwrap().get::<&B>().unwrap().0, 2);
    assert_eq!(stamps(&world), before);
}

#[test]
fn writing_one_entity_marks_its_row_and_column_only() {
    let (mut world, e) = world();
    let accesses: [Access; 6] = [
        ("get", |w, e| w.get::<&mut A>(e).unwrap().0 += 1),
        ("query_one_mut", |w, e| {
            w.query_one_mut::<&mut A>(e).unwrap().0 += 1
        }),
        ("entity", |w, e| {
            w.entity(e).unwrap().get::<&mut A>().unwrap().0 += 1
        }),
        ("insert, replacing", |w, e| w.insert_one(e, A(7)).unwrap()),
        ("a query reaching one row", |w, _| {
            w.query_mut::<&mut A>().into_iter().next();
        }),
        ("get_unchecked", |w, e| unsafe {
            w.get_unchecked::<&mut A>(e).unwrap().0 += 1
        }),
    ];
    for (what, access) in accesses {
        let before = stamps(&world);
        access(&mut world, e);
        let after = stamps(&world);
        assert_eq!(after.structure, before.structure, "{what}");
        assert!(after.a > before.a, "{what}: the column");
        assert!(after.a_rows[0] > before.a_rows[0], "{what}: its row");
        assert_eq!(after.a_rows[1], before.a_rows[1], "{what}: another row");
        assert_eq!(after.b, before.b, "{what}: another column");
    }
}

#[test]
fn handing_out_a_column_marks_every_row_written_or_not() {
    let (mut world, e) = world();
    let accesses: [Access; 4] = [
        ("query", |w, _| {
            w.query::<&mut A>().iter().for_each(|_| ());
        }),
        ("query_mut", |w, _| {
            w.query_mut::<&mut A>().into_iter().for_each(|_| ());
        }),
        ("an optional query", |w, _| {
            w.query_mut::<(&B, Option<&mut A>)>()
                .into_iter()
                .for_each(|_| ());
        }),
        ("a column", |w, _| {
            let archetype = w.archetypes().find(|a| a.has::<A>()).unwrap();
            archetype.get::<&mut A>().unwrap();
        }),
    ];
    for (what, access) in accesses {
        let before = stamps(&world);
        access(&mut world, e);
        let after = stamps(&world);
        assert!(after.a > before.a, "{what}");
        assert!(
            after.a_rows.iter().zip(&before.a_rows).all(|(a, b)| a > b),
            "{what}: every row"
        );
        assert_eq!(after.b, before.b, "{what}: another column");
    }
}

#[test]
fn a_row_keeps_its_stamp_when_another_entity_takes_its_place() {
    let mut world = World::new();
    let first = world.spawn((A(1), B(2)));
    let second = world.spawn((A(3), B(4)));
    world.get::<&mut A>(second).unwrap().0 += 1;
    let written = stamps(&world).a_rows[1];
    world.despawn(first).unwrap();
    // The second entity moved into row 0, its stamp with it.
    assert_eq!(stamps(&world).a_rows, vec![written]);
}

#[test]
fn adding_moving_or_removing_an_entity_replaces_the_structure_stamp() {
    let (mut world, e) = world();
    let changes: [Access; 4] = [
        ("spawn", |w, _| {
            w.spawn((A(3), B(4)));
        }),
        ("move out and back", |w, e| {
            w.insert_one(e, 5u8).unwrap();
            w.remove_one::<u8>(e).unwrap();
        }),
        ("despawn", |w, e| w.despawn(e).unwrap()),
        ("clear", |w, _| w.clear()),
    ];
    for (what, change) in changes {
        let before = stamps(&world).structure;
        change(&mut world, e);
        assert!(stamps(&world).structure > before, "{what}");
    }
}

#[test]
fn another_world_never_shares_a_stamp() {
    let (first, _) = world();
    let (second, _) = world();
    let (a, b) = (stamps(&first), stamps(&second));
    assert!(a.structure != b.structure && a.a != b.a && a.b != b.b);
}

#[test]
fn a_stamp_taken_now_is_older_than_any_later_change() {
    let (world, e) = world();
    let now = hecs::fresh_change_stamp();
    assert!(stamps(&world).a <= now);
    world.get::<&mut A>(e).unwrap().0 += 1;
    assert!(stamps(&world).a > now);
}
