//! The built-in provider catalog (`docs/design-m4.md`, section 5.2): the
//! file parses, each factory of the build has an entry, and each entry has a
//! factory.

use std::collections::BTreeSet;

use ai_chatrooms::catalog;
use ai_chatrooms::model::ProviderId;
use ai_chatrooms::state::app_factories;

#[test]
fn the_builtin_file_parses() {
    let catalog = catalog::builtin().unwrap();
    assert_eq!(catalog.overlay, catalog::OverlayState::Absent);
}

#[test]
fn each_factory_has_an_entry_and_each_entry_a_factory() {
    let catalog = catalog::builtin().unwrap();
    let factories = app_factories(&catalog).unwrap();
    let from_factories: BTreeSet<ProviderId> = factories
        .iter()
        .map(|factory| factory.descriptor().id.clone())
        .collect();
    assert_eq!(
        from_factories.len(),
        factories.len(),
        "two factories have one ID"
    );
    let from_catalog: BTreeSet<ProviderId> = catalog.ids().cloned().collect();
    assert_eq!(from_factories, from_catalog);
}

#[test]
fn a_catalog_with_no_entry_for_a_factory_is_an_error() {
    let empty = catalog::Catalog::default();
    let error = app_factories(&empty).err().unwrap();
    assert!(
        matches!(error, catalog::CatalogError::Invalid(_)),
        "{error}"
    );
}

#[test]
fn each_key_variable_is_a_route_variable() {
    let catalog = catalog::builtin().unwrap();
    for factory in app_factories(&catalog).unwrap() {
        let descriptor = factory.descriptor();
        for key in descriptor.key_variables {
            assert!(
                descriptor.route_variables.contains(key),
                "{}: {key}",
                descriptor.id
            );
        }
    }
}
