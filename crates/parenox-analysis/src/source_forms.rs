mod packed;

use self::packed::PackedForms;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use crate::checker::Declarations;
use crate::reader::{self, Conditionals, Form};

/// Semantic forms of an immutable source revision.
#[derive(Default)]
pub(crate) struct SourceForms {
    forms: OnceLock<Box<[Form]>>,
    deferred: Option<(Arc<str>, Conditionals<'static>)>,
    packed: Option<PackedForms>,
}

impl SourceForms {
    pub(crate) fn parsed(forms: Vec<Form>) -> Self {
        Self {
            forms: OnceLock::from(forms.into_boxed_slice()),
            deferred: None,
            packed: None,
        }
    }

    pub(crate) fn deferred(source: Arc<str>, conditionals: Conditionals<'static>) -> Self {
        Self {
            forms: OnceLock::new(),
            deferred: Some((source, conditionals)),
            packed: None,
        }
    }

    pub(crate) fn compact(forms: &[Form], source_bytes: usize) -> Self {
        Self {
            forms: OnceLock::new(),
            deferred: None,
            packed: Some(PackedForms::new(forms, source_bytes)),
        }
    }

    pub(crate) fn is_packed(&self) -> bool {
        self.packed.is_some()
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.forms.get().is_some()
    }

    pub(crate) fn slice(&self) -> &[Form] {
        self.forms.get_or_init(|| self.restore())
    }

    /// Visit an existing tree or restore it for the lifetime of the traversal.
    pub(crate) fn with_slice<T>(&self, visit: impl FnOnce(&[Form]) -> T) -> T {
        match self.forms.get() {
            Some(forms) => visit(forms),
            None => visit(&self.restore()),
        }
    }

    fn restore(&self) -> Box<[Form]> {
        if let Some(packed) = &self.packed {
            return packed.unpack();
        }
        let Some((source, conditionals)) = &self.deferred else {
            return Box::default();
        };
        let (mut read, error) = reader::read_for_check_recovering(source, *conditionals, None);
        assert!(error.is_none(), "previously parsed source revision");
        Declarations::restore_source_forms(source, &mut read).expect("previously resolved source");
        read.forms.into_boxed_slice()
    }
}

impl Deref for SourceForms {
    type Target = [Form];

    fn deref(&self) -> &Self::Target {
        self.slice()
    }
}
