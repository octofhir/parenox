use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use parenox::{Report, Session};
use serde_json::Value;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

struct Classpath(PathBuf);

struct MemberAnnotation<'a> {
    member: &'a str,
    descriptor: &'a str,
    site: AnnotationSite<'a>,
}

#[derive(Clone, Copy)]
enum AnnotationSite<'a> {
    Declaration,
    TypeUse(&'a [u8]),
    Parameter { index: u8, count: u8 },
}

impl Classpath {
    fn new(name: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("parenox-jvm-{name}-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let classpath = Self(directory);
        // Stand-ins for machines without a local JDK. No test loads these classes.
        classpath.write("java/lang/Object", None, &[], &[]);
        classpath.write("java/lang/String", Some("java/lang/Object"), &[], &[]);
        classpath.write(
            "java/util/Map",
            Some("java/lang/Object"),
            &[],
            &[(0x0401, "get", "(Ljava/lang/Object;)Ljava/lang/Object;")],
        );
        classpath
    }

    fn write(
        &self,
        class: &str,
        parent: Option<&str>,
        fields: &[(&str, &str)],
        methods: &[(u16, &str, &str)],
    ) {
        let fields: Vec<_> = fields.iter().map(|&(name, ty)| (1, name, ty)).collect();
        self.write_members(class, parent, &fields, methods);
    }

    fn write_members(
        &self,
        class: &str,
        parent: Option<&str>,
        fields: &[(u16, &str, &str)],
        methods: &[(u16, &str, &str)],
    ) {
        self.write_annotated_members(class, parent, fields, methods, &[]);
    }

    fn write_annotated_members(
        &self,
        class: &str,
        parent: Option<&str>,
        fields: &[(u16, &str, &str)],
        methods: &[(u16, &str, &str)],
        annotations: &[MemberAnnotation<'_>],
    ) {
        let mut pool = Vec::new();
        let mut count = 1u16;
        let mut entry = |tag: u8, value: &[u8]| {
            pool.push(tag);
            if tag == 1 {
                pool.extend(u16::try_from(value.len()).unwrap().to_be_bytes());
            }
            pool.extend(value);
            count += 1;
            count - 1
        };
        let mut class_entry = |name: &str| {
            let name = entry(1, name.as_bytes());
            entry(7, &name.to_be_bytes())
        };
        let name = class_entry(class);
        let parent = parent.map_or(0, class_entry);
        let mut definitions = Vec::new();
        for (fields, members) in [(true, fields), (false, methods)] {
            definitions.extend(u16::try_from(members.len()).unwrap().to_be_bytes());
            for &(flags, name, ty) in members {
                assert_eq!(ty.starts_with('('), !fields);
                let member_annotations: Vec<_> = annotations
                    .iter()
                    .filter(|annotation| annotation.member == name)
                    .collect();
                let count = u16::try_from(member_annotations.len()).unwrap();
                let name = entry(1, name.as_bytes());
                let ty = entry(1, ty.as_bytes());
                for value in [flags, name, ty, count] {
                    definitions.extend(value.to_be_bytes());
                }
                for annotation in member_annotations {
                    let annotation_type = entry(1, annotation.descriptor.as_bytes());
                    let value = [annotation_type.to_be_bytes(), 0u16.to_be_bytes()].concat();
                    let mut payload = Vec::new();
                    let attr = match annotation.site {
                        AnnotationSite::Declaration => {
                            payload.extend(1u16.to_be_bytes());
                            payload.extend(&value);
                            "RuntimeInvisibleAnnotations"
                        }
                        AnnotationSite::TypeUse(target) => {
                            payload.extend(1u16.to_be_bytes());
                            payload.extend(target);
                            payload.extend(&value);
                            "RuntimeVisibleTypeAnnotations"
                        }
                        AnnotationSite::Parameter { index, count } => {
                            payload.push(count);
                            for current in 0..count {
                                payload.extend(u16::from(current == index).to_be_bytes());
                                if current == index {
                                    payload.extend(&value);
                                }
                            }
                            "RuntimeInvisibleParameterAnnotations"
                        }
                    };
                    let attr = entry(1, attr.as_bytes());
                    definitions.extend(attr.to_be_bytes());
                    definitions.extend(u32::try_from(payload.len()).unwrap().to_be_bytes());
                    definitions.extend(payload);
                }
            }
        }
        let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52];
        bytes.extend(count.to_be_bytes());
        bytes.extend(pool);
        for value in [0x0421, name, parent, 0] {
            bytes.extend(value.to_be_bytes());
        }
        bytes.extend(definitions);
        bytes.extend(0u16.to_be_bytes());
        let path = self.0.join(format!("{class}.class"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn session(&self) -> Session {
        let mut session = Session::default().with_unannotated_bodies(true);
        session.set_java_classpath(vec![self.0.clone()]);
        session
    }

    fn archive(&self, path: &Path, classes: &[&str]) {
        self.archive_with_sources(path, classes, &[]);
    }

    fn archive_with_sources(&self, path: &Path, classes: &[&str], sources: &[(&str, &str)]) {
        let mut archive = ZipWriter::new(fs::File::create(path).unwrap());
        for class in classes {
            let resource = format!("{class}.class");
            archive
                .start_file(
                    &resource,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .unwrap();
            archive
                .write_all(&fs::read(self.0.join(resource)).unwrap())
                .unwrap();
        }
        for &(name, source) in sources {
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(source.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
    }
}

impl Drop for Classpath {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn findings<'a>(source: &'a str, report: &'a Report, code: &str) -> Vec<&'a str> {
    report
        .diagnostics
        .iter()
        .filter(|finding| finding.code == code)
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

#[test]
fn scalar_predicates_keep_possible_classpath_interface_branches() {
    let classes = Classpath::new("jvm-interface-scalar-guard");
    classes.write(
        "probe/Cell",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "text", "()Ljava/lang/CharSequence;")],
    );
    let source = r#"
(ns demo (:require [clojure.string :as str]))
(defn direct {:t/sig '[:-> t/any]} []
  (let [value (probe.Cell/text)]
    (if (string? value) (inc "direct branch") :other)))
(defn stored {:t/sig '[:-> t/any]} []
  (let [value (probe.Cell/text) text? (string? value)]
    (if text? (inc "saved branch") :other)))
(defn render {:t/sig '[:-> string?]} []
  (let [value (probe.Cell/text) text? (string? value)]
    (if text? (str/upper-case value) "")))
"#;
    let report = classes.session().check("scalar_interface.clj", source);
    assert!(report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 2, "{report:#?}");
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["\"direct branch\"", "\"saved branch\""],
        "{report:#?}"
    );
}

#[test]
fn throw_checks_nominal_classes_and_keeps_unknown_exception_paths_reachable() {
    let classes = Classpath::new("throwable-operands");
    classes.write("java/lang/Throwable", Some("java/lang/Object"), &[], &[]);
    classes.write(
        "java/lang/IllegalArgumentException",
        Some("java/lang/Throwable"),
        &[],
        &[(1, "<init>", "()V")],
    );
    classes.write(
        "fixtures/VendorFailure",
        Some("java/lang/Throwable"),
        &[],
        &[(1, "<init>", "()V")],
    );
    classes.write(
        "fixtures/PlainObject",
        Some("java/lang/Object"),
        &[],
        &[(1, "<init>", "()V")],
    );
    let source = r#"(ns demo (:import [fixtures VendorFailure PlainObject]))
      (defn exact {:t/sig '[:-> #{:handled}]} []
        (let [error (IllegalArgumentException.)]
          (try (throw error)
               (catch NullPointerException _ :unreachable)
               (catch RuntimeException _ :handled))))
      (defn guarded {:t/sig '[t/any :-> #{:handled}]} [value]
        (if (instance? Throwable value)
          (try (throw value) (catch Throwable _ :handled))
          :handled))
      (defn wrapped {:t/sig '[:-> t/any]} []
        (let [error (VendorFailure.)]
          [(ex-info "wrapper" {} error)
           (try (throw error) (catch Throwable _ :handled))]))
      (defn non-exception {:t/sig '[:-> nil?]} []
        (let [plain (PlainObject.)]
          (if (instance? Throwable plain) (inc "unreachable") (ex-message plain))))
      (defn casts {:t/sig '[:-> #{:rejected}]} []
        (let [not-an-error (PlainObject.)]
          (try (throw not-an-error)
               (catch ClassCastException _ :rejected)
               (catch Error _ :unreachable))))
      (defn unknown {:t/sig '[t/any :-> number?]} [value]
        (try (throw value)
             (catch Error _ (inc "invalid-handler"))))"#;
    let report = classes.session().check("throw_contracts.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["not-an-error", "\"invalid-handler\""],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX9004"),
        ["value"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 3, "{report:#?}");
}

#[test]
fn classpath_catches_follow_the_exception_hierarchy_and_type_the_binding() {
    let classes = Classpath::new("nominal-catches");
    classes.write("java/lang/Throwable", Some("java/lang/Object"), &[], &[]);
    classes.write(
        "fixtures/ParentFault",
        Some("java/lang/Throwable"),
        &[],
        &[(1, "status", "()I")],
    );
    classes.write(
        "fixtures/LeafFault",
        Some("fixtures/ParentFault"),
        &[],
        &[(1, "<init>", "()V")],
    );
    classes.write("fixtures/OtherFault", Some("java/lang/Throwable"), &[], &[]);
    classes.write("fixtures/PlainObject", Some("java/lang/Object"), &[], &[]);
    let source = r#"(ns demo
        (:require [clojure.test :as t])
        (:import [fixtures ParentFault LeafFault OtherFault PlainObject]))
      (defn exact {:t/sig '[:-> number?]} []
        (let [error (LeafFault.)]
          (try (throw error)
               (catch OtherFault _ (inc "unreachable"))
               (catch ParentFault caught (.status caught)))))
      (defn open {:t/sig '[t/any :-> number?]} [value]
        (try (throw value)
             (catch ParentFault caught (.status caught))
             (catch Throwable _ 0)))
      (defn wrong-class {:t/sig '[:-> number?]} []
        (try 0 (catch PlainObject _ 1)))
      (t/deftest inherited-assertion
        (let [error (LeafFault.)]
          (t/is (thrown? ParentFault (throw error)))))"#;
    let report = classes.session().check("nominal_test.clj", source);
    assert_eq!(
        findings(source, &report, "PNX1001"),
        ["PlainObject"],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX9004"),
        ["value"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 2, "{report:#?}");
}

#[test]
fn field_nullness_uses_outer_annotations_and_all_visible_declarations() {
    const NOT_NULL: &str = "Lorg/jetbrains/annotations/NotNull;";
    const NON_NULL: &str = "Lorg/jspecify/annotations/NonNull;";
    const NULLABLE: &str = "Lorg/jspecify/annotations/Nullable;";
    const FIELD: &[u8] = &[0x13, 0];
    const ARRAY_ELEMENT: &[u8] = &[0x13, 1, 0, 0];
    let classes = Classpath::new("jvm-annotated-fields");
    classes.write_annotated_members(
        "fixtures/Fields",
        Some("java/lang/Object"),
        &[
            (0x0019, "STATIC_TEXT", "Ljava/lang/String;"),
            (0x0001, "text", "Ljava/lang/String;"),
            (0x0009, "whole", "[Ljava/lang/String;"),
            (0x0009, "elements", "[Ljava/lang/String;"),
            (0x0009, "conflicting", "Ljava/lang/String;"),
            (0x0019, "unannotated", "Ljava/lang/String;"),
        ],
        &[(0x0001, "<init>", "()V")],
        &[
            MemberAnnotation {
                member: "STATIC_TEXT",
                descriptor: NOT_NULL,
                site: AnnotationSite::Declaration,
            },
            MemberAnnotation {
                member: "text",
                descriptor: NON_NULL,
                site: AnnotationSite::TypeUse(FIELD),
            },
            MemberAnnotation {
                member: "whole",
                descriptor: NON_NULL,
                site: AnnotationSite::TypeUse(FIELD),
            },
            MemberAnnotation {
                member: "elements",
                descriptor: NON_NULL,
                site: AnnotationSite::TypeUse(ARRAY_ELEMENT),
            },
            MemberAnnotation {
                member: "conflicting",
                descriptor: NOT_NULL,
                site: AnnotationSite::Declaration,
            },
            MemberAnnotation {
                member: "conflicting",
                descriptor: NULLABLE,
                site: AnnotationSite::TypeUse(FIELD),
            },
        ],
    );
    classes.write_annotated_members(
        "fixtures/Child",
        Some("fixtures/Fields"),
        &[(0x0001, "text", "Ljava/lang/String;")],
        &[(0x0001, "<init>", "()V")],
        &[MemberAnnotation {
            member: "text",
            descriptor: NULLABLE,
            site: AnnotationSite::TypeUse(FIELD),
        }],
    );
    let source = r#"(ns demo (:import [fixtures Fields Child]))
        (defn static-text {:t/sig '[:-> string?]} [] Fields/STATIC_TEXT)
        (defn field-text {:t/sig '[:-> string?]} [] (.-text (Fields.)))
        (defn whole-array {:t/sig '[:-> int?]} [] (alength Fields/whole))
        (defn elements-only {:t/sig '[:-> int?]} [] (alength Fields/elements))
        (defn conflicting {:t/sig '[:-> string?]} [] Fields/conflicting)
        (defn unannotated {:t/sig '[:-> string?]} [] Fields/unannotated)
        (defn inherited-shadow {:t/sig '[:-> string?]} [] (.-text (Child.)))"#;
    let report = classes.session().check("fields.clj", source);
    assert!(report.complete, "{report:#?}");
    let lines: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, "PNX2322", "{report:#?}");
            finding.span.start.line()
        })
        .collect();
    assert_eq!(lines, [5, 6, 7, 8]);
}

#[test]
fn explicit_method_annotations_refine_only_the_selected_return_type() {
    const JETBRAINS_NOT_NULL: &str = "Lorg/jetbrains/annotations/NotNull;";
    const JSPECIFY_NON_NULL: &str = "Lorg/jspecify/annotations/NonNull;";
    const JSPECIFY_NULLABLE: &str = "Lorg/jspecify/annotations/Nullable;";
    const RETURN: &[u8] = &[0x14, 0];
    const RETURN_ARRAY_ELEMENT: &[u8] = &[0x14, 1, 0, 0];
    const FIRST_PARAMETER: &[u8] = &[0x16, 0, 0];
    let classes = Classpath::new("jvm-annotated-returns");
    classes.write_annotated_members(
        "fixtures/Api",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0001, "<init>", "()V"),
            (0x0009, "open", "()Lfixtures/Api;"),
            (0x0009, "declared", "()Ljava/lang/String;"),
            (0x0009, "typeUse", "()Ljava/lang/String;"),
            (0x0009, "conflicting", "()Ljava/lang/String;"),
            (
                0x0009,
                "parameterOnly",
                "(Ljava/lang/String;)Ljava/lang/String;",
            ),
            (0x0009, "elements", "()[Ljava/lang/String;"),
            (0x0001, "virtualLabel", "()Ljava/lang/String;"),
            (0x0011, "finalLabel", "()Ljava/lang/String;"),
        ],
        &[
            MemberAnnotation {
                member: "declared",
                descriptor: JETBRAINS_NOT_NULL,
                site: AnnotationSite::Declaration,
            },
            MemberAnnotation {
                member: "typeUse",
                descriptor: JSPECIFY_NON_NULL,
                site: AnnotationSite::TypeUse(RETURN),
            },
            MemberAnnotation {
                member: "conflicting",
                descriptor: JETBRAINS_NOT_NULL,
                site: AnnotationSite::Declaration,
            },
            MemberAnnotation {
                member: "conflicting",
                descriptor: JSPECIFY_NULLABLE,
                site: AnnotationSite::TypeUse(RETURN),
            },
            MemberAnnotation {
                member: "parameterOnly",
                descriptor: JSPECIFY_NON_NULL,
                site: AnnotationSite::TypeUse(FIRST_PARAMETER),
            },
            MemberAnnotation {
                member: "elements",
                descriptor: JSPECIFY_NON_NULL,
                site: AnnotationSite::TypeUse(RETURN_ARRAY_ELEMENT),
            },
            MemberAnnotation {
                member: "virtualLabel",
                descriptor: JSPECIFY_NON_NULL,
                site: AnnotationSite::TypeUse(RETURN),
            },
            MemberAnnotation {
                member: "finalLabel",
                descriptor: JSPECIFY_NON_NULL,
                site: AnnotationSite::TypeUse(RETURN),
            },
        ],
    );
    let source = r#"(ns demo (:require [clojure.string :as s]) (:import [fixtures Api]))
(defn declaration [] (s/trim (Api/declared)))
(defn type-use [] (s/trim (Api/typeUse)))
(defn conflict [] (s/trim (Api/conflicting)))
(defn parameter [] (s/trim (Api/parameterOnly "a")))
(defn array [] (alength (Api/elements)))
(defn exact [] (s/trim (.virtualLabel (Api.))))
(defn open-virtual []
  (when-some [api (Api/open)] (s/trim (.virtualLabel api))))
(defn open-final []
  (when-some [api (Api/open)] (s/trim (.finalLabel api))))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        [
            "(Api/conflicting)",
            "(Api/parameterOnly \"a\")",
            "(Api/elements)",
            "(.virtualLabel api)"
        ],
        "{report:#?}"
    );
}

#[test]
fn method_parameter_nullness_respects_positions_and_keeps_evaluating() {
    const LEGACY_NONNULL: &str = "Lorg/jetbrains/annotations/NotNull;";
    const TYPE_NONNULL: &str = "Lorg/jspecify/annotations/NonNull;";
    const TYPE_NULLABLE: &str = "Lorg/jspecify/annotations/Nullable;";
    const ROOT_PARAMETER: &[u8] = &[0x16, 0, 0];
    const PARAMETER_ARRAY_ELEMENT: &[u8] = &[0x16, 0, 1, 0, 0];
    let classes = Classpath::new("jvm-annotated-parameters");
    classes.write_annotated_members(
        "fixtures/Api",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0009, "legacy", "(Ljava/lang/String;Ljava/lang/String;)I"),
            (0x0009, "typeUse", "(Lfixtures/Api;)I"),
            (0x0009, "elements", "([Ljava/lang/String;)I"),
            (
                0x0009,
                "shortLayout",
                "(Ljava/lang/String;Ljava/lang/String;)I",
            ),
            (0x0009, "conflict", "(Ljava/lang/String;)I"),
        ],
        &[
            MemberAnnotation {
                member: "legacy",
                descriptor: LEGACY_NONNULL,
                site: AnnotationSite::Parameter { index: 1, count: 2 },
            },
            MemberAnnotation {
                member: "typeUse",
                descriptor: TYPE_NONNULL,
                site: AnnotationSite::TypeUse(ROOT_PARAMETER),
            },
            MemberAnnotation {
                member: "elements",
                descriptor: TYPE_NONNULL,
                site: AnnotationSite::TypeUse(PARAMETER_ARRAY_ELEMENT),
            },
            MemberAnnotation {
                member: "shortLayout",
                descriptor: LEGACY_NONNULL,
                site: AnnotationSite::Parameter { index: 0, count: 1 },
            },
            MemberAnnotation {
                member: "conflict",
                descriptor: LEGACY_NONNULL,
                site: AnnotationSite::Parameter { index: 0, count: 1 },
            },
            MemberAnnotation {
                member: "conflict",
                descriptor: TYPE_NULLABLE,
                site: AnnotationSite::TypeUse(ROOT_PARAMETER),
            },
        ],
    );
    let source = r#"(ns demo (:require [clojure.string :as s]) (:import [fixtures Api]))
(defn contract-violation []
  (Api/legacy "a" nil)
  (s/trim :continues))
(defn good-legacy [] (Api/legacy nil "b"))
(defn type-use [] (Api/typeUse nil))
(defn nested [] (Api/elements nil))
(defn short-layout {:t/sig '[:-> int?]} [] (Api/shortLayout nil nil))
(defn conflict [] (Api/conflict nil))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["nil", ":continues", "nil"],
        "{report:#?}"
    );
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && finding.message.contains("JVM parameter nullness positions")
        }),
        "{report:#?}"
    );
}

#[test]
fn nullable_inherited_method_does_not_require_the_lookup_class() {
    let classes = Classpath::new("jvm-nullable-inherited-method");
    classes.write(
        "fixtures/Connection",
        Some("java/lang/Object"),
        &[],
        &[(0x0001, "setTimeout", "(I)V")],
    );
    classes.write(
        "fixtures/SecureConnection",
        Some("fixtures/Connection"),
        &[],
        &[],
    );
    classes.write(
        "fixtures/Connections",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "open", "()Lfixtures/Connection;")],
    );
    let source = r#"(ns demo (:import [fixtures SecureConnection Connections]))
(defn nullable []
  (let [^SecureConnection conn (Connections/open)]
    (.setTimeout conn 10)))
(defn guarded []
  (when-some [^SecureConnection conn (Connections/open)]
    (.setTimeout conn 10)))
(defn bad-argument []
  (when-some [^SecureConnection conn (Connections/open)]
    (.setTimeout conn "bad")))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["conn", "\"bad\""],
        "{report:#?}"
    );
    let mut errors = report
        .diagnostics
        .iter()
        .filter(|item| item.code == "PNX2322");
    let receiver = errors.next().unwrap();
    assert_eq!(receiver.expected.as_deref(), Some("Non-nil JVM receiver"));
    assert_eq!(
        receiver.actual.as_deref(),
        Some("Nil | fixtures.Connection")
    );
    assert_eq!(
        receiver
            .contract
            .as_ref()
            .map(|origin| origin.name.as_str()),
        Some("fixtures.SecureConnection/.setTimeout")
    );
    assert_eq!(errors.next().unwrap().expected.as_deref(), Some("Number"));
    assert_eq!(report.stats.checked_functions, 3);
}

#[test]
fn direct_methods_use_inherited_descriptors_and_keep_reflective_dispatch_open() {
    let classes = Classpath::new("methods");
    classes.write(
        "fixtures/Base",
        Some("java/lang/Object"),
        &[("year", "I")],
        &[
            (0x0401, "plusDays", "(J)Lfixtures/Calendar;"),
            (0x0401, "getYear", "()I"),
            (0x0401, "pick", "(I)I"),
            (0x0401, "pick", "(Ljava/lang/String;)I"),
            (0x0481, "tags", "([Ljava/lang/String;)V"),
        ],
    );
    classes.write("fixtures/Calendar", Some("fixtures/Base"), &[], &[]);
    let source = r#"(ns demo (:import [fixtures Calendar]))
(defn invalid [^Calendar date] (.plusDays date "30"))
(defn valid {:t/sig '[t/any :-> int?]} [^Calendar date]
  (. date (getYear)))
(defn qualified [^Calendar date] (Calendar/.plusDays date false))
(defn unknown [{:keys [date]}] (.plusDays date "30"))
(defn overloaded {:t/sig '[t/any :-> t/any]} [^Calendar date] (.pick date false))
(defn reflected {:t/sig '[t/any :-> t/any]} [^Calendar date] (.getYears date))
(defn long-dot {:t/sig '[t/any :-> t/any]} [^Calendar date] (. date (getYaer)))
(defn positioned [^Calendar date] (Calendar/.getYears date))
(defn field {:t/sig '[t/any :-> t/any]} [^Calendar date] (.year date))
(defn varargs {:t/sig '[t/any :-> t/any]} [^Calendar date] (.tags date "a" "b"))
(defn short-circuit {:t/sig '[t/any :-> t/any]} [^Calendar date]
  (.plusDays date (do (throw (ex-info "stop" {})) "not evaluated")))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["\"30\"", "false"],
        "{report:#?}"
    );
    assert!(
        findings(source, &report, "PNX2339").is_empty(),
        "{report:#?}"
    );
    let suggestions = report
        .diagnostics
        .iter()
        .flat_map(|finding| {
            finding.suggestions.iter().map(move |suggestion| {
                assert_eq!(finding.severity, "warning");
                assert_eq!(suggestion.applicability, "requires-review");
                suggestion.replacement.as_str()
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(suggestions, [".getYear", "getYear", "Calendar/.getYear"]);
    for (line, word) in [(7, "overload"), (12, "varargs")] {
        assert!(
            report.diagnostics.iter().any(|finding| {
                finding.span.start.line() == line && finding.message.contains(word)
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn reads_java_fields_and_respects_the_method_precedence_of_each_form() {
    let classes = Classpath::new("field-reads");
    let class = "fixtures/Fields";
    let parent = "fixtures/ParentFields";
    classes.write_members(
        parent,
        Some("java/lang/Object"),
        &[(0x0019, "LIMIT", "J"), (1, "inherited", "Z")],
        &[],
    );
    classes.write_members(
        class,
        Some(parent),
        &[
            (0x0009, "COUNT", "I"),
            (0x0019, "SAME", "I"),
            (0x0019, "PARAMS", "I"),
            (0x0019, "LABEL", "Ljava/lang/String;"),
            (0x0009, "HOLDER", "Lfixtures/Fields;"),
            (1, "count", "J"),
            (1, "next", "Lfixtures/Fields;"),
            (1, "array", "[I"),
            (2, "privateField", "I"),
        ],
        &[
            (1, "<init>", "()V"),
            (1, "count", "()Z"),
            (1, "array", "(I)Z"),
            (0x0009, "SAME", "()Z"),
            (0x0009, "PARAMS", "(I)Z"),
        ],
    );
    let jar = classes.0.join("fields.jar");
    classes.write("java/lang/Class", Some("java/lang/Object"), &[], &[]);
    classes.archive(
        &jar,
        &[class, parent, "java/lang/Object", "java/lang/Class"],
    );
    let mut session = Session::default();
    session.set_java_classpath(vec![jar]);
    let valid = r#"(ns demo (:require [clojure.spec.alpha :as s]) (:import [fixtures Fields]))
(defn a {:t/sig '[:-> int?]} [] Fields/COUNT)
(defn b {:t/sig '[:-> int?]} [] (Fields/COUNT))
(defn c {:t/sig '[:-> int?]} [] (. Fields LIMIT))
(defn d {:t/sig '[:-> int?]} [] (. Fields -SAME))
(defn e {:t/sig '[:-> int?]} [] Fields/SAME)
(defn f {:t/sig '[:-> boolean?]} [] (Fields/SAME))
(defn g {:t/sig '[:-> boolean?]} [] (. Fields SAME))
(defn h {:t/sig '[:-> boolean?]} [] (. Fields (SAME)))
(defn i {:t/sig '[:-> int?]} [] (. Fields PARAMS))
(defn j {:t/sig '[:-> int?]} [] (.-count (Fields.)))
(defn k {:t/sig '[:-> int?]} [] (. (Fields.) -count))
(defn l {:t/sig '[:-> boolean?]} [] (.count (Fields.)))
(defn m {:t/sig '[:-> boolean?]} [] (. (Fields.) (count)))
(defn n {:t/sig '[:-> boolean?]} [] (.-inherited (Fields.)))
(defn o {:t/sig '[:-> (s/nilable string?)]} [] Fields/LABEL)
(defn p {:t/sig '[:-> int?]} [] (if-some [xs (.array (Fields.))] (aset-int xs 0 1) 0))
(defn q {:t/sig '[:-> int?]} [] ^{:param-tags []} Fields/COUNT)"#;
    let report = session.check("demo.clj", valid);
    assert!(
        report.ok && report.complete && report.diagnostics.is_empty(),
        "{report:#?}"
    );

    let invalid = r#"(ns demo (:import [fixtures Fields]))
(defn a {:t/sig '[:-> int?]} [] (.-privateField (Fields.)))
(defn b {:t/sig '[:-> int?]} [] (. Fields -count))
(defn c {:t/sig '[:-> string?]} [] Fields/LABEL)
(defn d {:t/sig '[:-> int?]} [] (.-count Fields/HOLDER))
(defn e {:t/sig '[:-> int?]} [] (.-count (.-next (Fields.))))
(defn f {:t/sig '[:-> boolean?]} [] (Fields/PARAMS))
(defn g {:t/sig '[:-> boolean?]} [] (. (Fields.) (array)))
(defn h {:t/sig '[:-> int?]} [] (.-SAME Fields))"#;
    let report = session.check("demo.clj", invalid);
    assert_eq!(
        findings(invalid, &report, "PNX2339"),
        [".-privateField", "-count", ".-SAME"],
        "{report:#?}"
    );
    assert_eq!(
        findings(invalid, &report, "PNX2322"),
        ["Fields/LABEL", "Fields/HOLDER", "(.-next (Fields.))"],
        "{report:#?}"
    );
    assert_eq!(
        findings(invalid, &report, "PNX2554").len(),
        2,
        "{report:#?}"
    );
    assert!(report.complete, "{report:#?}");
}

#[test]
fn selects_overloads_from_exact_field_and_method_descriptors_in_chains() {
    let classes = Classpath::new("result-descriptors");
    let class = "fixtures/Probe";
    classes.write_members(
        class,
        Some("java/lang/Object"),
        &[
            (0x0009, "COUNT", "I"),
            (0x0009, "OBJECT", "Ljava/lang/Object;"),
            (0x0009, "STRINGS", "[Ljava/lang/String;"),
            (1, "id", "J"),
        ],
        &[
            (1, "<init>", "()V"),
            (1, "<init>", "([Ljava/lang/String;)V"),
            (1, "<init>", "([Ljava/lang/Object;)V"),
            (1, "idValue", "()I"),
            (0x0009, "count", "()I"),
            (0x0009, "large", "()J"),
            (0x0009, "ints", "()[I"),
            (0x0009, "chars", "()[C"),
            (0x0009, "probe", "()Lfixtures/Probe;"),
            (0x0009, "objects", "()[[Ljava/lang/String;"),
            (0x0009, "primitive", "(I)I"),
            (0x0009, "primitive", "(J)Z"),
            (0x0009, "primitive", "(Z)C"),
            (0x0009, "primitive", "(Ljava/lang/Boolean;)V"),
            (0x0009, "array", "([I)I"),
            (0x0009, "array", "([C)C"),
            (0x0009, "array", "([Ljava/lang/String;)I"),
            (0x0009, "array", "([Ljava/lang/Object;)Z"),
            (0x0009, "array", "([[Ljava/lang/String;)Z"),
            (0x0009, "reference", "(Lfixtures/Probe;)I"),
            (0x0009, "reference", "(Ljava/lang/String;)Z"),
            (0x0009, "reference", "(Ljava/lang/Object;)C"),
        ],
    );
    let archive = classes.0.join("results.jar");
    classes.archive(&archive, &[class, "java/lang/Object", "java/lang/String"]);
    let mut session = Session::default();
    session.set_java_classpath(vec![archive]);
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> int?]} [] (Probe/primitive Probe/COUNT))
(defn b {:t/sig '[:-> int?]} [] (Probe/primitive (Probe/count)))
(defn c {:t/sig '[:-> boolean?]} [] (Probe/primitive (Probe/large)))
(defn d {:t/sig '[:-> boolean?]} [] (Probe/primitive (.-id (Probe.))))
(defn e {:t/sig '[:-> int?]} [] (Probe/primitive (.idValue (Probe.))))
(defn f {:t/sig '[:-> int?]} [] (Probe/primitive (.length "abc")))
(defn g {:t/sig '[:-> char?]} [] (Probe/primitive (.startsWith "abc" "a")))
(defn h {:t/sig '[:-> int?]} [] (Probe/array (Probe/ints)))
(defn i {:t/sig '[:-> char?]} [] (Probe/array (Probe/chars)))
(defn j {:t/sig '[:-> int?]} [] (Probe/array Probe/STRINGS))
(defn k {:t/sig '[:-> boolean?]} [] (Probe/array (Probe/objects)))
(defn l {:t/sig '[:-> t/any]} [] (Probe. Probe/STRINGS))
(defn m {:t/sig '[:-> int?]} [] (Probe/reference (Probe/probe)))
(defn n {:t/sig '[:-> char?]} [] (Probe/reference Probe/OBJECT))"#;
    let valid = session.check("demo.clj", source);
    assert!(
        valid.ok && valid.complete && valid.diagnostics.is_empty(),
        "{valid:#?}"
    );

    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} []
  (let [p (identity (Probe.))] (Probe/primitive (.idValue p))))
(defn b {:t/sig '[boolean? :-> t/any]} [flag]
  (Probe/primitive (if flag (Probe/count) (Probe/large))))
(defn c {:t/sig '[:-> int?]} [] (.idValue (Probe/probe)))"#;
    let incomplete = session.check("demo.clj", source);
    assert_eq!(
        findings(source, &incomplete, "PNX9001"),
        [
            "(Probe/primitive (.idValue p))",
            "(Probe/primitive (if flag (Probe/count) (Probe/large)))",
        ],
        "{incomplete:#?}"
    );
    assert_eq!(
        findings(source, &incomplete, "PNX2322"),
        ["(Probe/probe)"],
        "{incomplete:#?}"
    );

    let wrappers = r#"(ns demo (:import [fixtures Probe]))
(defn- helper. [] (Probe/count))
(defmacro .identity [x] x)
(defn helper-call {:t/sig '[:-> t/any]} [] (Probe/primitive (demo/helper.)))
(defn macro-call {:t/sig '[:-> t/any]} [] (Probe/primitive (.identity (Probe/count))))"#;
    let report = session.check("demo.clj", wrappers);
    let gaps = findings(wrappers, &report, "PNX9001");
    assert!(
        gaps.contains(&"(Probe/primitive (demo/helper.))"),
        "{report:#?}"
    );
    assert!(
        gaps.contains(&"(Probe/primitive (.identity (Probe/count)))"),
        "{report:#?}"
    );

    let mut repeated = String::from(
        "(ns demo (:import [fixtures Probe]))\n\
         (defn- pass-through [x] x)\n\
         (defn repeated {:t/sig '[:-> t/any]} [] (do\n",
    );
    for _ in 0..270 {
        repeated.push_str("(pass-through (Probe/count))\n");
    }
    repeated.push_str("))");
    let report = session.check("demo.clj", &repeated);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn simple_let_aliases_preserve_compiler_descriptors_without_treating_flow_as_hints() {
    let classes = Classpath::new("descriptor-locals");
    let class = "fixtures/Probe";
    classes.write_members(
        class,
        Some("java/lang/Object"),
        &[
            (0x0009, "COUNT", "I"),
            (0x0009, "STRINGS", "[Ljava/lang/String;"),
            (0x0009, "BOXED", "Ljava/lang/Integer;"),
            (1, "id", "J"),
        ],
        &[
            (1, "<init>", "()V"),
            (1, "<init>", "([Ljava/lang/String;)V"),
            (1, "<init>", "([Ljava/lang/Object;)V"),
            (1, "idValue", "()I"),
            (0x0009, "value", "()Lfixtures/Probe;"),
            (0x0009, "count", "()I"),
            (0x0009, "large", "()J"),
            (0x0009, "flag", "()Z"),
            (0x0009, "chars", "()[C"),
            (0x0009, "nested", "()[[Ljava/lang/String;"),
            (0x0009, "primitive", "(I)I"),
            (0x0009, "primitive", "(J)Z"),
            (0x0009, "primitive", "(Z)C"),
            (0x0009, "primitive", "(Ljava/lang/Integer;)Z"),
            (0x0009, "array", "([C)C"),
            (0x0009, "array", "([Ljava/lang/String;)I"),
            (0x0009, "array", "([Ljava/lang/Object;)Z"),
            (0x0009, "array", "([[Ljava/lang/String;)I"),
            (0x0009, "array", "(Ljava/lang/Object;)C"),
            (0x0009, "reference", "(Lfixtures/Probe;)I"),
            (0x0009, "reference", "(Ljava/lang/Object;)Z"),
        ],
    );
    let jar = classes.0.join("locals.jar");
    classes.archive(&jar, &[class, "java/lang/Object", "java/lang/String"]);
    let mut session = Session::default();
    session.set_java_classpath(vec![jar]);
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> int?]} []
  (let [first Probe/COUNT alias first] (Probe/primitive alias)))
(defn b {:t/sig '[:-> boolean?]} []
  (let* [first (Probe/large) alias first] (Probe/primitive alias)))
(defn c {:t/sig '[:-> char?]} []
  (let [value (Probe/flag)] (Probe/primitive value)))
(defn d {:t/sig '[:-> boolean?]} []
  (let [value Probe/BOXED] (Probe/primitive value)))
(defn e {:t/sig '[:-> boolean?]} []
  (let [p (Probe.) value (.-id p)] (Probe/primitive value)))
(defn f {:t/sig '[:-> char?]} []
  (let [value (Probe/chars) alias value] (Probe/array alias)))
(defn g {:t/sig '[:-> int?]} []
  (let [value Probe/STRINGS alias value] (Probe/array alias)))
(defn h {:t/sig '[:-> int?]} []
  (let [value (Probe/nested) alias value] (Probe/array alias)))
(defn i {:t/sig '[:-> t/any]} []
  (let [value Probe/STRINGS alias value] (Probe. alias)))
(defn j {:t/sig '[:-> char?]} []
  (let [value Probe/STRINGS ^Object boxed value alias boxed] (Probe/array alias)))
(defn k {:t/sig '[:-> int?]} []
  (let [value (Probe/value) alias value] (Probe/reference alias)))
(defn l {:t/sig '[:-> int?]} []
  (let [value Probe/COUNT alias value value (Probe/large)] (Probe/primitive alias)))
(defn m {:t/sig '[:-> boolean?]} []
  (let [value Probe/COUNT alias value value (Probe/large)] (Probe/primitive value)))
(defn n {:t/sig '[:-> int?]} []
  (let [value Probe/COUNT] (Probe/primitive ^int value)))
(defn named-do {:t/sig '[:-> int?]} []
  (let [value (Probe/value) alias (do value)] (Probe/reference alias)))
(defn named-if {:t/sig '[boolean? :-> int?]} [flag]
  (let [value (Probe/value) alias (if flag value nil)] (Probe/reference alias)))"#;
    let report = session.check("demo.clj", source);
    assert!(
        report.ok && report.complete && report.diagnostics.is_empty(),
        "{report:#?}"
    );

    let negative = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} []
  (let [value Probe/COUNT value (identity value)] (Probe/primitive value)))
(defn b {:t/sig '[:-> t/any]} []
  (let [[value] [(Probe/count)]] (Probe/primitive value)))
(defn c {:t/sig '[boolean? :-> t/any]} [again]
  (loop [value Probe/COUNT] (if again (recur "boxed") (Probe/primitive value))))
(defn d {:t/sig '[:-> int?]} []
  (let [value (Probe/value) alias value] (.idValue alias)))
(defn e {:t/sig '[:-> t/any]} []
  (let [^long value (Probe/count)] (Probe/primitive value)))
(defn f {:t/sig '[:-> t/any]} []
  (let [value Probe/COUNT] (Probe/primitive ^long value)))"#;
    let report = session.check("demo.clj", negative);
    assert_eq!(
        findings(negative, &report, "PNX9001"),
        [
            "(Probe/primitive value)",
            "(Probe/primitive value)",
            "(Probe/primitive value)",
            "(Probe/primitive ^long value)",
        ],
        "{report:#?}"
    );
    assert_eq!(findings(negative, &report, "PNX2322"), ["alias"]);
    assert_eq!(findings(negative, &report, "PNX1001"), ["long"]);
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn jvm_let_descriptors_match_pinned_clojure() {
    let probe = r#"(do
  (assert (= "1.13.0-alpha11" (clojure-version)))
  (assert (= Integer/MIN_VALUE
             (let [x Integer/MIN_VALUE alias x] (Math/abs alias))))
  (assert (= Integer
             (let* [x (Integer/numberOfLeadingZeros (int 5)) alias x]
               (class (Math/abs alias)))))
  (assert (= "abc"
             (let [x (.toCharArray "abc") alias x] (String/valueOf alias))))
  (assert (.startsWith (let [x (.toCharArray "abc") ^Object alias x]
                         (String/valueOf alias))
                       "[C@"))
  (assert (= Long (loop [x Integer/MIN_VALUE] (class (Math/abs x))))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-e", probe])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn simple_loops_stabilize_jvm_classes_over_all_lexical_recur_edges() {
    let classes = Classpath::new("loop-descriptors");
    let class = "fixtures/Probe";
    classes.write_members(
        class,
        Some("java/lang/Object"),
        &[
            (9, "COUNT", "I"),
            (9, "FRACTION", "F"),
            (9, "BYTE", "B"),
            (9, "SHORT", "S"),
            (9, "CHAR", "C"),
            (9, "FLAG", "Z"),
            (9, "STRINGS", "[Ljava/lang/String;"),
        ],
        &[
            (9, "named", "()Lfixtures/Probe;"),
            (9, "pick", "(I)C"),
            (9, "pick", "(J)I"),
            (9, "pick", "(F)C"),
            (9, "pick", "(D)Z"),
            (9, "pick", "(B)Z"),
            (9, "pick", "(S)I"),
            (9, "pick", "(C)C"),
            (9, "pick", "(Z)Z"),
            (9, "pick", "([Ljava/lang/String;)I"),
            (9, "pick", "([Ljava/lang/Object;)Z"),
            (9, "pick", "(Lfixtures/Probe;)I"),
            (9, "pick", "(Ljava/lang/Object;)C"),
            (1, "idValue", "()I"),
        ],
    );
    let jar = classes.0.join("loops.jar");
    classes.archive(&jar, &[class, "java/lang/Object", "java/lang/String"]);
    let mut session = Session::default();
    session.set_java_classpath(vec![jar]);
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> int?]} []
  (loop [value Probe/COUNT] (Probe/pick value)))
(defn b {:t/sig '[:-> boolean?]} []
  (loop* [value Probe/FRACTION again true]
    (if again (recur value false) (Probe/pick value))))
(defn c {:t/sig '[:-> boolean?]} []
  (loop [value Probe/BYTE again true] (if again (recur value false) (Probe/pick value))))
(defn d {:t/sig '[:-> int?]} []
  (loop [value Probe/SHORT] (Probe/pick value)))
(defn e {:t/sig '[:-> char?]} []
  (loop [value Probe/CHAR] (Probe/pick value)))
(defn f {:t/sig '[:-> boolean?]} []
  (loop [value Probe/FLAG again true] (if again (recur value false) (Probe/pick value))))
(defn g {:t/sig '[:-> int?]} []
  (loop [value Probe/STRINGS again true] (if again (recur nil false) (Probe/pick value))))
(defn h {:t/sig '[:-> int?]} []
  (loop [value (Probe/named) again true] (if again (recur nil false) (Probe/pick value))))
(defn i {:t/sig '[:-> int?]} []
  (loop [value Probe/COUNT again true]
    (if again
      (let [value (int 5) alias value] (recur alias false))
      (Probe/pick value))))
(defn j {:t/sig '[:-> int?]} []
  (loop [value Probe/COUNT]
    (if false
      (loop [value Probe/COUNT] (if false (recur "inner") value))
      (Probe/pick value))))
(defn k {:t/sig '[:-> int?]} []
  (loop [value Probe/COUNT alias value again true]
    (if again (recur (inc value) alias false) (Probe/pick alias))))
(defn l {:t/sig '[:-> boolean?]} []
  (loop [value Probe/FRACTION again true]
    (if again (recur (dec value) false) (Probe/pick value))))"#;
    let report = session.check("demo.clj", source);
    assert!(
        report.ok && report.complete && report.diagnostics.is_empty(),
        "{report:#?}"
    );

    let negative = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} []
  (loop [value Probe/COUNT] (if false (recur "dead but boxed") (Probe/pick value))))
(defn b {:t/sig '[:-> t/any]} []
  (loop [value Probe/COUNT dependent Probe/COUNT]
    (if false (recur "dead but boxed" value) (Probe/pick dependent))))
(defn c {:t/sig '[:-> t/any]} []
  (loop [value Probe/COUNT]
    (if false (let [value "shadow"] (recur value)) (Probe/pick value))))
(defn d {:t/sig '[:-> t/any]} []
  (loop [value Probe/STRINGS] (if false (recur "wrong array") (Probe/pick value))))
(defn e {:t/sig '[:-> int?]} []
  (loop [value (Probe/named) again true] (if again (recur nil false) (.idValue value))))
(defn f {:t/sig '[:-> t/any]} []
  (loop [value Probe/COUNT alias value]
    (if false (recur "boxed first" alias) (Probe/pick alias))))"#;
    let report = session.check("demo.clj", negative);
    assert_eq!(
        findings(negative, &report, "PNX9001"),
        [
            "(Probe/pick value)",
            "(Probe/pick dependent)",
            "(Probe/pick value)",
            "(Probe/pick value)",
            "(Probe/pick alias)",
        ],
        "{report:#?}"
    );
    assert_eq!(
        findings(negative, &report, "PNX2322"),
        ["value"],
        "{report:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn jvm_loop_descriptors_match_pinned_clojure() {
    let probe = r#"(do
  (assert (= "1.13.0-alpha11" (clojure-version)))
  (assert (= 2147483648
             (loop [x Integer/MIN_VALUE] (Math/abs x))))
  (assert (= Double
             (loop* [x (Float/parseFloat "3") again true]
               (if again (recur (float 2.0) false) (class (Math/abs x))))))
  (assert (= -2
             (loop [x Integer/MIN_VALUE again true]
               (if again (recur (int -2) false) x))))
  (assert (= [Byte Short Character Boolean]
             [(loop [x Byte/MAX_VALUE] (class x))
              (loop [x Short/MAX_VALUE] (class x))
              (loop [x Character/MAX_VALUE] (class x))
              (loop [x (Boolean/parseBoolean "true")] (class x))]))
  (assert (= Integer
             (loop [x Integer/MAX_VALUE] (if false (recur "boxed") (class x)))))
  (assert (= Float
             (loop [x Float/MAX_VALUE] (if false (recur "boxed") (class x)))))
  (assert (= Long
             (loop [x Integer/MIN_VALUE alias x again true]
               (if again (recur (inc x) alias false) (class (Math/abs alias))))))
  (assert (= Double
             (loop [x Float/MAX_VALUE again true]
               (if again (recur (dec x) false) (class (Math/abs x))))))
  (assert (= Integer
             (loop [x Integer/MAX_VALUE alias x]
               (if false (recur "boxed" alias) (class alias)))))
  (assert (= :char-array
             (try (loop [x (.toCharArray "abc") again true]
                    (if again (recur nil false) (String/valueOf x)))
                  (catch NullPointerException _ :char-array)))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-e", probe])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn compound_jvm_classes_keep_written_branch_types_separate_from_runtime_flow() {
    let classes = Classpath::new("compound-descriptors");
    let class = "fixtures/Probe";
    classes.write_members(
        class,
        Some("java/lang/Object"),
        &[
            (9, "INT", "I"),
            (9, "LONG", "J"),
            (9, "BOXED", "Ljava/lang/Integer;"),
            (9, "CHARS", "[C"),
            (9, "OBJECT", "Ljava/lang/Object;"),
        ],
        &[
            (9, "number", "()I"),
            (9, "words", "()Ljava/lang/String;"),
            (9, "named", "()Lfixtures/Probe;"),
            (9, "chars", "()[C"),
            (9, "pick", "(I)I"),
            (9, "pick", "(J)Z"),
            (9, "pick", "(Ljava/lang/Integer;)C"),
            (9, "pick", "([C)I"),
            (9, "pick", "(Ljava/lang/String;)I"),
            (9, "pick", "(Lfixtures/Probe;)I"),
            (9, "pick", "(Ljava/lang/Object;)Z"),
            (1, "idValue", "()I"),
        ],
    );
    let jar = classes.0.join("compounds.jar");
    classes.archive(&jar, &[class, "java/lang/Object", "java/lang/String"]);
    let mut session = Session::default();
    session.set_java_classpath(vec![jar]);
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> int?]} []
  (Probe/pick (do (identity :prefix) Probe/INT)))
(defn b {:t/sig '[boolean? :-> int?]} [flag]
  (Probe/pick (if flag Probe/INT (Probe/number))))
(defn c {:t/sig '[boolean? :-> int?]} [flag]
  (let [value (if flag (Probe/number) (int 5))]
    (Probe/pick value)))
(defn d {:t/sig '[:-> int?]} []
  (Probe/pick (if true Probe/INT (Probe/number))))
(defn e {:t/sig '[:-> int?]} []
  (Probe/pick (if false (Probe/number) Probe/INT)))
(defn f {:t/sig '[boolean? :-> int?]} [flag]
  (Probe/pick (if flag Probe/CHARS (Probe/chars))))
(defn g {:t/sig '[boolean? :-> int?]} [flag]
  (let [value (if flag Probe/CHARS)] (Probe/pick value)))
(defn h {:t/sig '[:-> int?]} []
  (Probe/pick (if true nil (Probe/chars))))
(defn i {:t/sig '[:-> int?]} []
  (Probe/pick (let [local Probe/INT] local)))
(defn j {:t/sig '[:-> int?]} []
  (Probe/pick (let* [local (Probe/number)] (do local))))
(defn k {:t/sig '[boolean? :-> int?]} [flag]
  (let [label (Probe/words)]
    (Probe/pick (if flag label (Probe/words)))))"#;
    let report = session.check("demo.clj", source);
    assert!(
        report.ok && report.complete && report.diagnostics.is_empty(),
        "{report:#?}"
    );

    let negative = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} []
  (Probe/pick (if true Probe/INT Probe/LONG)))
(defn b {:t/sig '[:-> t/any]} []
  (Probe/pick (if true Probe/INT Probe/BOXED)))
(defn c {:t/sig '[:-> t/any]} []
  (Probe/pick (if true Probe/INT nil)))
(defn d {:t/sig '[:-> t/any]} []
  (Probe/pick (if true (Probe/words) Probe/OBJECT)))
(defn e {:t/sig '[boolean? :-> t/any]} [flag]
  (Probe/pick (if flag Probe/INT (identity Probe/INT))))
(defn f {:t/sig '[:-> int?]} []
  (.idValue (if true nil (Probe/named))))"#;
    let report = session.check("demo.clj", negative);
    assert_eq!(
        findings(negative, &report, "PNX9001"),
        [
            "(Probe/pick (if true Probe/INT Probe/LONG))",
            "(Probe/pick (if true Probe/INT Probe/BOXED))",
            "(Probe/pick (if true Probe/INT nil))",
            "(Probe/pick (if true (Probe/words) Probe/OBJECT))",
            "(Probe/pick (if flag Probe/INT (identity Probe/INT)))",
        ],
        "{report:#?}"
    );
    assert_eq!(
        findings(negative, &report, "PNX2322"),
        ["(if true nil (Probe/named))"],
        "{report:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn jvm_compound_descriptors_match_pinned_clojure() {
    let probe = r#"(do
  (assert (= "1.13.0-alpha11" (clojure-version)))
  (assert (= Integer/MIN_VALUE (Math/abs (do (identity :prefix) Integer/MIN_VALUE))))
  (assert (= Integer/MIN_VALUE (Math/abs (let [n Integer/MIN_VALUE] n))))
  (assert (= Integer (class (Math/abs (if true Integer/MIN_VALUE (Integer/parseInt "-4"))))))
  (assert (= "xyz"
             ((fn [flag] (String. (if flag (.toCharArray "abc") (.toCharArray "xyz"))))
              false)))
  (assert (= :char-array
             (try (String/valueOf (if true nil (.toCharArray "abc")))
                  (catch NullPointerException _ :char-array))))
  (doseq [form ['(Math/abs (if true Integer/MIN_VALUE Long/MAX_VALUE))
                '(Math/abs (if true Integer/MIN_VALUE (Integer/valueOf (int 0))))
                '(Math/abs (if true Integer/MIN_VALUE nil))]]
    (let [warnings (java.io.StringWriter.)]
      (binding [*err* warnings *warn-on-reflection* true] (eval form))
      (assert (.contains (.toString warnings) "Reflection warning")))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-e", probe])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn array_reads_use_the_jvm_inliner_class_without_losing_component_flow_facts() {
    let classes = Classpath::new("jvm-array-read");
    let class = "fixtures/Probe";
    classes.write_members(
        class,
        Some("java/lang/Object"),
        &[(9, "NUMBERS", "[I"), (9, "WORDS", "[Ljava/lang/String;")],
        &[
            (9, "matrix", "()[[I"),
            (9, "pick", "(I)I"),
            (9, "pick", "(J)Z"),
            (9, "pick", "(C)C"),
            (9, "pick", "(Ljava/lang/String;)I"),
            (9, "pick", "([I)C"),
            (9, "pick", "(Ljava/lang/Object;)Z"),
        ],
    );
    let jar = classes.0.join("arrays.jar");
    classes.archive(&jar, &[class, "java/lang/Object", "java/lang/String"]);
    let mut session = Session::default();
    session.set_java_classpath(vec![jar]);
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]) (:import [fixtures Probe]))
(defn a {:t/sig '[:-> int?]} [] (Probe/pick (aget (int-array [7]) 0)))
(defn b {:t/sig '[:-> int?]} [] (Probe/pick (clojure.core/alength (long-array [7]))))
(defn c {:t/sig '[:-> char?]} [] (Probe/pick (aget (char-array [\a]) 0)))
(defn d {:t/sig '[:-> int?]} []
  (let [xs (int-array [7]) n (alength xs)]
    (Probe/pick n)))
(defn e {:t/sig '[:-> int?]} []
  (let [xs Probe/NUMBERS]
    (if (nil? xs) 0 (Probe/pick (aget xs 0)))))
(defn f {:t/sig '[:-> boolean?]} []
  (let [xs Probe/WORDS]
    (if (nil? xs) false (Probe/pick (aget xs 0)))))
(defn g {:t/sig '[:-> (s/nilable string?)]} []
  (let [xs Probe/WORDS]
    (if (nil? xs) nil (aget xs 0))))
(defn h {:t/sig '[:-> boolean?]} []
  (let [xs (Probe/matrix)]
    (if (nil? xs) false (Probe/pick (aget xs 0)))))
(defn i {:t/sig '[:-> int?]} []
  (let [xs (Probe/matrix)]
    (if (nil? xs) 0
      (let [row (aget xs 0)]
        (if (nil? row) 0 (Probe/pick (aget ^ints row 0)))))))"#;
    let report = session.check("demo.clj", source);
    assert!(
        report.ok && report.complete && report.diagnostics.is_empty(),
        "{report:#?}"
    );

    let negative = r#"(ns demo (:require [clojure.string :as str]) (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} [] (Probe/pick (aget (identity (int-array [7])) 0)))
(defn b {:t/sig '[:-> t/any]} [] (Probe/pick (alength (identity (int-array [7])))))
(defn c {:t/sig '[:-> t/any]} [] (Probe/pick (apply aget [(int-array [7]) 0])))
(defn d {:t/sig '[:-> int?]} [] (Probe/pick (aget (int-array [7]) 5)))
(defn e {:t/sig '[:-> int?]} []
  (let [xs Probe/NUMBERS] (Probe/pick (aget xs 0))))
(defn f {:t/sig '[:-> string?]} []
  (let [xs Probe/WORDS]
    (if (nil? xs) "empty" (str/upper-case (aget xs 0)))))"#;
    let report = session.check("demo.clj", negative);
    assert_eq!(
        findings(negative, &report, "PNX9001"),
        [
            "(Probe/pick (aget (identity (int-array [7])) 0))",
            "(Probe/pick (alength (identity (int-array [7]))))",
            "(Probe/pick (apply aget [(int-array [7]) 0]))",
        ],
        "{report:#?}"
    );
    assert_eq!(findings(negative, &report, "PNX2801"), ["5"], "{report:#?}");
    assert_eq!(
        findings(negative, &report, "PNX2322"),
        ["xs", "(aget xs 0)"],
        "{report:#?}"
    );
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn jvm_array_read_descriptors_match_pinned_clojure() {
    let probe = r#"(do
  (assert (= "1.13.0-alpha11" (clojure-version)))
  (assert (= Integer (class (Math/abs (aget (int-array [-7]) 0)))))
  (assert (= Integer (class (Math/abs (alength (long-array [7]))))))
  (assert (= Integer (let [xs (int-array [7])] (class (Math/abs (aget xs 0))))))
  (let [^char/2 matrix (make-array Character/TYPE 1 1)]
    (assert (.startsWith (String/valueOf (aget matrix 0)) "[C@"))
    (assert (= Character (class (aget ^chars (aget matrix 0) 0)))))
  (doseq [form ['(Math/abs (aget (identity (int-array [7])) 0))
                '(Math/abs (alength (identity (int-array [7]))))
                '(Math/abs (apply aget [(int-array [7]) 0]))]]
    (let [warnings (java.io.StringWriter.)]
      (binding [*err* warnings *warn-on-reflection* true] (eval form))
      (assert (.contains (.toString warnings) "Reflection warning")))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-M", "-e", probe])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn overloads_pick_exact_and_more_specific_signatures_without_guessing() {
    let classes = Classpath::new("overloads");
    classes.write("fixtures/Parent", Some("java/lang/Object"), &[], &[]);
    classes.write("fixtures/Child", Some("fixtures/Parent"), &[], &[]);
    classes.write("fixtures/Other", Some("java/lang/Object"), &[], &[]);
    classes.write(
        "fixtures/Probe",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0401, "pick", "(I)Z"),
            (0x0401, "pick", "(J)I"),
            (0x0401, "pick", "(Ljava/lang/String;)I"),
            (0x0401, "pick", "(Ljava/lang/Object;)Z"),
            (0x0401, "specific", "(Lfixtures/Parent;)Z"),
            (0x0401, "specific", "(Lfixtures/Child;)I"),
            (0x0401, "ambiguous", "(Lfixtures/Child;)I"),
            (0x0401, "ambiguous", "(Lfixtures/Other;)Z"),
            (0x0401, "cross", "(Lfixtures/Child;Lfixtures/Parent;)I"),
            (0x0401, "cross", "(Lfixtures/Parent;Lfixtures/Child;)Z"),
            (0x0401, "bridge", "(Ljava/lang/String;)I"),
            (0x1041, "bridge", "(Ljava/lang/Object;)Ljava/lang/Object;"),
            (0x0009, "staticPick", "(J)I"),
            (0x0009, "staticPick", "(I)Z"),
        ],
    );
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[t/any :-> int?]} [^Probe p] (.pick p 1))
(defn b {:t/sig '[t/any :-> boolean?]} [^Probe p] (Probe/.pick p (int 1)))
(defn c {:t/sig '[t/any string? :-> int?]} [^Probe p ^String x] (.pick p x))
(defn d {:t/sig '[t/any :-> int?]} [^Probe p] (.specific p nil))
(defn e {:t/sig '[:-> boolean?]} [] (Probe/staticPick (int 1)))
(defn f {:t/sig '[t/any :-> int?]} [^Probe p] (.bridge p "one"))
(defn g {:t/sig '[t/any :-> t/any]} [^Probe p] (.ambiguous p nil))
(defn h {:t/sig '[t/any :-> t/any]} [^Probe p] (Probe/.cross p nil nil))
(defn i {:t/sig '[t/any t/any :-> t/any]} [^Probe p x] (.pick p x))
(defn wrong {:t/sig '[t/any :-> int?]} [^Probe p] (.pick p (int 1)))"#;
    let report = classes.session().check("demo.clj", source);
    let rows = report
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.code.as_str(),
                finding.severity,
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("PNX1001", "error", ".ambiguous"),
            ("PNX1001", "error", "Probe/.cross"),
            ("PNX9001", "warning", "(.pick p x)"),
            ("PNX2322", "error", "(.pick p (int 1))"),
        ],
        "{report:#?}"
    );
}

#[test]
fn varargs_require_one_explicit_array_and_can_compete_with_fixed_overloads() {
    let classes = Classpath::new("varargs");
    classes.write(
        "fixtures/Probe",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0481, "pick", "([I)I"),
            (0x0481, "pick", "([Ljava/lang/Object;)Z"),
            (0x0401, "pick", "(Ljava/lang/String;)C"),
            (0x0481, "nested", "([[I)I"),
            (0x0481, "nested", "([Ljava/lang/Object;)Z"),
            (0x0089, "format", "(Ljava/lang/String;[Ljava/lang/Object;)I"),
            (0x0481, "strings", "([Ljava/lang/String;)I"),
        ],
    );
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[t/any :-> int?]} [^Probe p] (.pick p (int-array [1 2])))
(defn b {:t/sig '[t/any :-> boolean?]} [^Probe p] (.pick p (object-array 0)))
(defn c {:t/sig '[t/any :-> char?]} [^Probe p] (.pick p "one"))
(defn covariant {:t/sig '[t/any :-> int?]} [^Probe p] (.nested p nil))
(defn d {:t/sig '[:-> int?]} [] (Probe/format "one" (object-array [1])))
(defn empty-but-explicitly-null {:t/sig '[:-> int?]} [] (Probe/format "one" nil))
(defn spread {:t/sig '[:-> t/any]} [] (Probe/format "%s %s" "a" "b"))
(defn missing {:t/sig '[:-> t/any]} [] (Probe/format "one"))
(defn single {:t/sig '[:-> t/any]} [] (Probe/format "%s" "a"))
(defn wrong-array {:t/sig '[:-> t/any]} [] (Probe/format "%s" (int-array [1])))
(defn wrong-component {:t/sig '[t/any :-> t/any]} [^Probe p] (.strings p (object-array ["one"])))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2554"),
        ["Probe/format", "Probe/format"],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX2322"),
        [r#""a""#, "(int-array [1])", r#"(object-array ["one"])"#],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 5, "{report:#?}");
    assert!(report.diagnostics.iter().all(|finding| {
        finding
            .help
            .as_deref()
            .is_some_and(|help| help.contains("one explicit JVM array"))
    }));
}

#[test]
fn java_constructors_share_overload_rules_but_are_not_inherited() {
    let classes = Classpath::new("constructors");
    classes.write(
        "fixtures/Base",
        Some("java/lang/Object"),
        &[],
        &[(0x0001, "<init>", "(III)V")],
    );
    classes.write("fixtures/Payload", Some("java/lang/Object"), &[], &[]);
    classes.write(
        "fixtures/Unimported",
        Some("java/lang/Object"),
        &[],
        &[(0x0001, "<init>", "()V")],
    );
    classes.write(
        "fixtures/Probe",
        Some("fixtures/Base"),
        &[],
        &[
            (0x0001, "<init>", "(J)V"),
            (0x0001, "<init>", "(Ljava/lang/String;)V"),
            (0x0001, "<init>", "(Lfixtures/Payload;)V"),
            (0x0002, "<init>", "(IZ)V"),
            (0x1001, "<init>", "(ZZZZ)V"),
            (0x0081, "<init>", "(Ljava/lang/String;[I)V"),
            (0x0008, "<clinit>", "()V"),
        ],
    );
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn a {:t/sig '[:-> t/any]} [] (Probe. "one"))
(defn b {:t/sig '[:-> t/any]} [] (new Probe 1))
(defn c {:t/sig '[:-> t/any]} [] (fixtures.Probe/new "one" (int-array [1 2])))
(defn qualified {:t/sig '[:-> t/any]} [] (^[] fixtures.Unimported/new))
(defn chosen {:t/sig '[:-> t/any]} [] (^[String] Probe/new nil))
(defn synthetic {:t/sig '[:-> t/any]} [] (Probe. true false true false))
(defn ambiguous {:t/sig '[:-> t/any]} [] (Probe. nil))
(defn spread {:t/sig '[:-> t/any]} [] (new Probe "one" 2))
(defn inherited {:t/sig '[:-> t/any]} [] (new Probe 1 2 3))
(defn private-ctor {:t/sig '[:-> t/any]} [] (^[int boolean] Probe/new 1 true))
(defn tagged-synthetic {:t/sig '[:-> t/any]} [] (^[boolean boolean boolean boolean] Probe/new true false true false))
(defn after-throw {:t/sig '[:-> t/any]} [] (new Probe (throw (ex-info "stop" {})) 1 2))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX1001"),
        [
            "Probe.",
            "[int boolean]",
            "[boolean boolean boolean boolean]"
        ],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX2554"),
        ["Probe"],
        "{report:#?}"
    );
    assert_eq!(findings(source, &report, "PNX2322"), ["2"], "{report:#?}");
    assert_eq!(report.diagnostics.len(), 5, "{report:#?}");
}

#[test]
fn parameter_tags_select_one_signature_before_checking_call_arguments() {
    let classes = Classpath::new("parameter-tags");
    classes.write("fixtures/Payload", Some("java/lang/Object"), &[], &[]);
    classes.write(
        "fixtures/Probe",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0401, "pick", "(Ljava/lang/String;)I"),
            (0x0401, "pick", "(Lfixtures/Payload;)Z"),
            (0x0401, "route", "(Ljava/lang/String;J)I"),
            (0x0401, "route", "(Ljava/lang/String;Ljava/lang/String;)Z"),
            (0x0009, "staticPick", "(J)Z"),
            (0x0009, "staticPick", "(Ljava/lang/String;)I"),
            (0x0009, "array", "([I)I"),
            (0x0009, "array", "([Ljava/lang/Object;)Z"),
            (0x1041, "bridge", "(Ljava/lang/Object;)I"),
        ],
    );
    let source = r#"(ns demo (:import [fixtures Probe]))
(defn picked {:t/sig '[t/any :-> int?]} [^Probe p] (^[String] Probe/.pick p nil))
(defn wildcard {:t/sig '[t/any :-> int?]} [^Probe p] (^{:param-tags [_ long]} Probe/.route p nil 1))
(defn textual {:t/sig '[:-> int?]} [] (^["java.lang.String"] Probe/staticPick nil))
(defn array {:t/sig '[:-> int?]} [] (^[int/1] Probe/array (int-array [1])))
(defn descriptor {:t/sig '[:-> int?]} [] (^["[I"] Probe/array (int-array [1])))
(defn mismatch {:t/sig '[:-> t/any]} [] (^[long] Probe/staticPick "one"))
(defn wrong-arity {:t/sig '[:-> t/any]} [] (^[long] Probe/staticPick))
(defn still-ambiguous {:t/sig '[:-> t/any]} [] (^[_] Probe/staticPick 1))
(defn no-match {:t/sig '[:-> t/any]} [] (^[Object] Probe/staticPick "one"))
(defn bad-metadata {:t/sig '[:-> t/any]} [] (^{:param-tags :wrong} Probe/staticPick 1))
(defn bad-tag {:t/sig '[:-> t/any]} [] (^[1] Probe/staticPick 1))
(defn bridge {:t/sig '[t/any :-> t/any]} [^Probe p] (^[Object] Probe/.bridge p nil))
(defn unqualified {:t/sig '[t/any :-> t/any]} [^Probe p] (^[String] .pick p nil))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        [r#""one""#],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX2554"),
        ["Probe/staticPick"],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX1001"),
        ["[_]", "[Object]", ":wrong", "1", "[Object]", ".pick"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 8, "{report:#?}");
}

#[test]
fn tagged_jvm_values_work_as_callbacks_and_local_functions() {
    let classes = Classpath::new("jvm-callbacks");
    classes.write(
        "java/lang/String",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0001, "<init>", "(Ljava/lang/String;)V"),
            (0x0001, "length", "()I"),
        ],
    );
    classes.write(
        "fixtures/Probe",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0009, "parse", "(Ljava/lang/String;)I"),
            (0x0009, "parse", "(J)Z"),
            (0x0089, "pack", "(Ljava/lang/String;[Ljava/lang/Object;)I"),
            (0x0001, "size", "()I"),
        ],
    );
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]) (:import [fixtures Probe]))
(defn parse-all {:t/sig '[:-> (s/coll-of int? :kind vector?)]} []
  (mapv ^[String] Probe/parse ["1" "2"]))
(defn lengths {:t/sig '[:-> (s/coll-of int? :kind vector?)]} []
  (mapv ^[] String/.length ["a" "bc"]))
(defn make-string {:t/sig '[:-> string?]} []
  (let [make ^{:param-tags [String]} String/new] (make "hi")))
(defn long-overload {:t/sig '[:-> boolean?]} []
  (let [parse ^[long] Probe/parse] (parse 1)))
(defn pack {:t/sig '[:-> int?]} []
  (let [pack-args ^[String objects] Probe/pack] (pack-args "x" (object-array 0))))
(defn bad-argument {:t/sig '[:-> t/any]} []
  (let [parse ^[String] Probe/parse] (parse 42)))
(defn nil-receiver {:t/sig '[:-> t/any]} []
  (let [length ^[] String/.length] (length nil)))
(defn arity {:t/sig '[:-> t/any]} []
  (let [make ^[String] String/new] (make)))
(defn ambiguous {:t/sig '[:-> t/any]} [] (let [f ^[_] Probe/parse] f))
(defn untagged {:t/sig '[:-> t/any]} [] Probe/parse)
(defn nominal-receiver {:t/sig '[:-> t/any]} [] ^[] Probe/.size)"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["42", "nil"],
        "{report:#?}"
    );
    assert_eq!(findings(source, &report, "PNX2554").len(), 1, "{report:#?}");
    assert_eq!(findings(source, &report, "PNX1001"), ["[_]"], "{report:#?}");
    assert_eq!(
        findings(source, &report, "PNX9001"),
        ["Probe/parse", "Probe/.size"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 6, "{report:#?}");
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX2322"
            && finding
                .contract
                .as_ref()
                .is_some_and(|origin| origin.name == "fixtures.Probe/parse")
    }));
}

#[test]
fn matcher_quote_replacement_requires_and_returns_a_non_nil_string() {
    let classes = Classpath::new("jvm-matcher-quote-replacement");
    let descriptor = "(Ljava/lang/String;)Ljava/lang/String;";
    classes.write(
        "java/util/regex/Matcher",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "quoteReplacement", descriptor)],
    );
    classes.write(
        "java/lang/System",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "getProperty", descriptor)],
    );
    classes.write(
        "java/lang/Boolean",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "parseBoolean", "(Ljava/lang/String;)Z")],
    );

    let source = include_str!("fixtures/jvm-matcher-quote-replacement.clj");
    let report = classes
        .session()
        .check("matcher_quote_replacement.clj", source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            (
                "PNX2322",
                r#"(System/getProperty "parenox.missing-property")"#
            ),
            ("PNX2322", r#"(System/getProperty "file.separator")"#),
            ("PNX2322", "nil"),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 7);
}

#[test]
fn uri_to_string_returns_a_non_nil_string_without_changing_virtual_paths() {
    let classes = Classpath::new("jvm-uri-string");
    classes.write(
        "java/net/URI",
        Some("java/lang/Object"),
        &[],
        &[
            (
                0x0001,
                "<init>",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            ),
            (0x0001, "toString", "()Ljava/lang/String;"),
        ],
    );
    classes.write(
        "java/nio/file/Path",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "toString", "()Ljava/lang/String;")],
    );
    let source = include_str!("fixtures/jvm-uri-string.clj");
    let report = classes.session().check("jvm_uri_string.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["(.toString path)", "uri"],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 4);
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn uri_string_matches_the_pinned_clojure_jvm() {
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "zipfile:///tmp/test%20file.jar::src/core.clj"
                 (first (jvm-uri-string/archive-uri "/tmp/test file.jar" "src/core.clj"))))
      (assert (try (jvm-uri-string/virtual-path-string
                     (reify java.nio.file.Path (toString [_] nil)))
                   false
                   (catch NullPointerException _ true)))
      (assert (try (jvm-uri-string/nil-uri-receiver)
                   false
                   (catch NullPointerException _ true))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-M",
            "-i",
            "tests/fixtures/jvm-uri-string.clj",
            "-e",
            oracle,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn charset_name_is_non_nil_but_display_name_and_receivers_can_be_nil() {
    let classes = Classpath::new("jvm-charset-name");
    classes.write(
        "java/nio/charset/Charset",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0011, "name", "()Ljava/lang/String;"),
            (0x0001, "displayName", "()Ljava/lang/String;"),
        ],
    );
    classes.write_members(
        "java/nio/charset/StandardCharsets",
        Some("java/lang/Object"),
        &[(0x0019, "UTF_8", "Ljava/nio/charset/Charset;")],
        &[],
    );
    classes.write(
        "fixtures/CharsetProvider",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "load", "()Ljava/nio/charset/Charset;")],
    );
    let source = r#"(ns demo (:import [java.nio.charset Charset StandardCharsets]))
(defn name-text [] (subs (.name StandardCharsets/UTF_8) 0))
(defn display-text [^Charset charset] (subs (.displayName charset) 0))
(defn null-receiver []
  (let [^Charset charset (identity nil)] (.name charset)))
(defn reflective []
  (when-some [charset (identity (fixtures.CharsetProvider/load))]
    (subs (.name charset) 0)))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["(.displayName charset)", "charset", "(.name charset)"],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 4);
}

#[test]
fn system_line_separator_is_a_non_nil_string_without_folding_host_data() {
    let classes = Classpath::new("jvm-system-line-separator");
    classes.write(
        "java/lang/System",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0009, "lineSeparator", "()Ljava/lang/String;"),
            (
                0x0009,
                "getProperty",
                "(Ljava/lang/String;)Ljava/lang/String;",
            ),
        ],
    );
    classes.write(
        "fixtures/System",
        Some("java/lang/Object"),
        &[],
        &[(0x0009, "lineSeparator", "()Ljava/lang/String;")],
    );
    let source = r#"(ns separator)
(set! *warn-on-reflection* true)
(def line-separator "The system's line separator." (System/lineSeparator))
(defn from-root [] (subs line-separator 0))
(defn from-call [] (subs (java.lang.System/lineSeparator) 0))
(defn nullable-property [] (subs (System/getProperty "missing") 0))
(defn reject-text-as-number [] (+ 1 line-separator))"#;
    let report = classes.session().check("separator.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        [r#"(System/getProperty "missing")"#, "line-separator"],
        "{report:#?}"
    );
    assert!(
        findings(source, &report, "PNX9001").is_empty(),
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 4);

    let other = r#"(ns other)
(def separator (fixtures.System/lineSeparator))
(defn nullable [] (subs (fixtures.System/lineSeparator) 0))"#;
    let report = classes.session().check("other.clj", other);
    assert_eq!(
        findings(other, &report, "PNX9001"),
        ["(fixtures.System/lineSeparator)"],
        "{report:#?}"
    );
    assert_eq!(
        findings(other, &report, "PNX2322"),
        ["(fixtures.System/lineSeparator)"],
        "{report:#?}"
    );
}

#[test]
fn regexes_accept_jdk_text_buffers_without_treating_nil_or_numbers_as_text() {
    let classes = Classpath::new("jvm-regex-text");
    for class in ["java/lang/StringBuilder", "java/lang/StringBuffer"] {
        classes.write(
            class,
            Some("java/lang/Object"),
            &[],
            &[(0x0001, "<init>", "(Ljava/lang/String;)V")],
        );
    }
    let source = include_str!("fixtures/jvm-regex-text.clj");
    let report = classes.session().check("jvm_regex_text.clj", source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [("PNX2322", "nil"), ("PNX2322", "7")],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 5);
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn regex_text_buffers_match_the_pinned_clojure_jvm() {
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "file:///tmp/parenox.clj" (jvm-regex-text/conform-uri-scheme "file:/tmp/parenox.clj")))
      (assert (= ["a" "a" nil] (jvm-regex-text/capture-groups)))
      (assert (= "a" (jvm-regex-text/string-or-buffer true) (jvm-regex-text/string-or-buffer false)))
      (assert (try (jvm-regex-text/nil-text)
                   false
                   (catch NullPointerException _ true)))
      (assert (try (jvm-regex-text/not-text)
                   false
                   (catch ClassCastException _ true))))"#;
    let output = Command::new("clojure")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-M",
            "-i",
            "tests/fixtures/jvm-regex-text.clj",
            "-e",
            oracle,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn sequence_traversal_accepts_jvm_sources_and_distinguishes_raw_iterators() {
    let classes = Classpath::new("jvm-seqable");
    classes.write(
        "fixtures/Inputs",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0009, "values", "()Ljava/lang/Iterable;"),
            (0x0009, "chars", "()Ljava/lang/CharSequence;"),
            (0x0009, "entries", "()Ljava/util/Map;"),
            (0x0009, "custom", "()Lclojure/lang/Seqable;"),
            (0x0009, "cursor", "()Ljava/util/Iterator;"),
        ],
    );
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn suffix
  {:t/sig '[:-> (s/coll-of t/any :kind seq?)]}
  [] (drop 1 (fixtures.Inputs/values)))
(defn text-seq
  {:t/sig '[:-> (s/nilable (s/coll-of t/any :kind seq?))]}
  [] (seq (fixtures.Inputs/chars)))
(defn map-rest
  {:t/sig '[:-> (s/coll-of t/any :kind seq?)]}
  [] (rest (fixtures.Inputs/entries)))
(defn custom
  {:t/sig '[:-> (s/nilable (s/coll-of t/any :kind seq?))]}
  [] (seq (fixtures.Inputs/custom)))
(defn raw-iterator {:t/sig '[:-> t/any]} [] (seq (fixtures.Inputs/cursor)))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["(fixtures.Inputs/cursor)"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
}

#[test]
fn java_results_feed_chains_without_erasing_nil_or_compiler_dispatch() {
    let classes = Classpath::new("jvm-chains");
    classes.write(
        "fixtures/Named",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0001, "<init>", "(Ljava/lang/String;)V"),
            (0x0001, "getName", "()Ljava/lang/String;"),
            (0x0001, "getParent", "()Lfixtures/Named;"),
            (0x0001, "select", "(J)I"),
            (0x0001, "select", "(Ljava/lang/String;)Z"),
        ],
    );
    classes.write(
        "fixtures/Child",
        Some("fixtures/Named"),
        &[],
        &[(0x0001, "<init>", "()V")],
    );
    classes.write(
        "fixtures/Other",
        Some("java/lang/Object"),
        &[],
        &[(0x0001, "<init>", "()V")],
    );
    classes.write(
        "fixtures/Factory",
        Some("java/lang/Object"),
        &[],
        &[
            (0x0009, "open", "()Lfixtures/Child;"),
            (0x0009, "flag", "()Ljava/io/Serializable;"),
            (0x0009, "count", "(Lfixtures/Named;)I"),
            (0x0009, "pick", "(Lfixtures/Named;)Z"),
            (0x0009, "pick", "(Lfixtures/Child;)I"),
        ],
    );
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s])
  (:import [fixtures Named Child Other Factory]))
(defn direct {:t/sig '[:-> (s/nilable string?)]} [] (.getName (Named. "a")))
(defn inherited {:t/sig '[:-> int?]} []
  (let [entry (Child.) alias entry] (.select alias 1)))
(defn guarded {:t/sig '[:-> (s/nilable string?)]} []
  (when-some [parent (.getParent (Child.))] (.getName parent)))
(defn guarded-string {:t/sig '[:-> (s/nilable number?)]} []
  (when-some [name (.getName (Child.))] (.length name)))
(defn subtype {:t/sig '[:-> int?]} [] (Factory/count (Child.)))
(defn nested-overload {:t/sig '[:-> int?]} [] (Factory/pick (Factory/open)))
(defn erased-overload {:t/sig '[:-> t/any]} [] (Factory/pick (identity (Child.))))
(defn reflected-result {:t/sig '[:-> t/any]} []
  (Factory/pick (.getParent (identity (Child.)))))
(defn nullable {:t/sig '[:-> t/any]} [] (.getName (Factory/open)))
(defn misspelled {:t/sig '[:-> t/any]} [] (.getNmae (Child.)))
(defn upper-bound {:t/sig '[:-> t/any]} []
  (when-some [entry (Factory/open)] (.getNmae entry)))
(defn wrong-class {:t/sig '[:-> t/any]} [] (Factory/count (Other.)))
(defn not-always-true {:t/sig '[:-> #{true}]} [] (boolean (Factory/flag)))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX9001"),
        [
            "(Factory/pick (identity (Child.)))",
            "(Factory/pick (.getParent (identity (Child.))))",
            ".getNmae",
        ],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX2339"),
        [".getNmae"],
        "{report:#?}"
    );
    assert_eq!(
        findings(source, &report, "PNX2322"),
        ["(Factory/open)", "(Other.)", "(boolean (Factory/flag))"],
        "{report:#?}"
    );
    assert_eq!(report.diagnostics.len(), 7, "{report:#?}");
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX2339"
            && finding
                .suggestions
                .iter()
                .any(|edit| edit.replacement == ".getName")
    }));
}

#[test]
fn java_map_get_preserves_nil_evidence_and_respects_the_nil_guard() {
    let classes = Classpath::new("map");
    classes.write(
        "fixtures/Counter",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "get", "(Ljava/lang/Object;)I")],
    );
    let source = r#"(ns demo (:import [java.util Map] [fixtures Counter]))
(defn unchecked-lookup [^Map headers]
  (.length ^String (.get headers "request-id")))
(defn guarded {:t/sig '[t/any :-> t/any]} [^Map headers]
  (when-some [value (.get headers "request-id")] (.length ^String value)))
(defn literal {:t/sig '[:-> number?]} []
  (.length ^String (.get ^Map {"id" "a"} "id")))
(defn another-get {:t/sig '[t/any :-> t/any]} [value]
  (.get value "request-id"))
(defn not-a-map {:t/sig '[t/any :-> int?]} [^Counter c] (.get c "count"))"#;
    let report = classes.session().check("demo.clj", source);
    let [nil] = report
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX2322")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| panic!("{report:#?}"));
    let nil: &parenox::Diagnostic = nil;
    assert_eq!(nil.span.start.line(), 3);
    assert!(nil.actual.as_deref().is_some_and(|ty| ty.contains("Nil")));
    assert!(
        nil.notes
            .iter()
            .any(|note| note.contains("Map.get may return nil"))
    );
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|finding| matches!(finding.span.start.line(), 7 | 10)),
        "{report:#?}"
    );
}

#[test]
fn cli_reads_the_explicit_classpath_and_blames_the_java_argument() {
    let classes = Classpath::new("cli");
    classes.write(
        "fixtures/Day",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "plusDays", "(J)Lfixtures/Day;")],
    );
    let src = classes.0.join("src");
    fs::create_dir(&src).unwrap();
    fs::write(
        src.join("days.clj"),
        r#"(ns days (:import [fixtures Day]))
(defn advance [^Day date] (.plusDays date "tomorrow"))"#,
    )
    .unwrap();
    fs::write(
        classes.0.join("classpath.txt"),
        std::env::join_paths([&src, &classes.0])
            .unwrap()
            .as_encoded_bytes(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&classes.0)
        .args([
            "check",
            "--classpath",
            "classpath.txt",
            "--check-unannotated",
            "--allow-incomplete",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["code"] == "PNX2322"
                    && finding["contract"]["name"] == "fixtures.Day/.plusDays"
            }),
        "{report}"
    );
}

#[test]
fn missing_classpath_metadata_stays_incomplete_and_new_classpath_invalidates_reused_checks() {
    let classes = Classpath::new("classpath");
    let other = Classpath::new("alternate");
    classes.write(
        "fixtures/Counter",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "advance", "(J)I")],
    );
    other.write(
        "fixtures/Counter",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "advance", "(Ljava/lang/String;)I")],
    );
    let source = r#"(ns demo (:import [fixtures Counter]))
(defn version {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c "one"))"#;
    let unresolved = Session::default().check("demo.clj", source);
    assert!(
        unresolved
            .diagnostics
            .iter()
            .all(|finding| finding.severity == "warning")
    );
    assert!(!unresolved.complete);

    let mut session = classes.session();
    let first = session.check("demo.clj", source);
    assert_eq!(findings(source, &first, "PNX2322"), ["\"one\""]);
    let warm = session.check("demo.clj", source);
    assert_eq!(warm.stats.reused_functions, 1);
    session.set_java_classpath(vec![other.0.clone()]);
    let refreshed = session.check("demo.clj", source);
    assert!(refreshed.ok && refreshed.complete, "{refreshed:#?}");
    assert_eq!(refreshed.stats.reused_parses, 1);
    assert_eq!(refreshed.stats.checked_functions, 1);
}

#[test]
fn cli_uses_only_the_selected_cached_project_jars() {
    let classes = Classpath::new("project-manifest");
    let root = classes.0.canonicalize().unwrap();
    let class = "fixtures/Counter";
    let entries = [class, "java/lang/Object"];
    let write_jar = |path: &Path, descriptor| {
        classes.write(
            class,
            Some("java/lang/Object"),
            &[],
            &[(1, "advance", descriptor)],
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        classes.archive_with_sources(path, &entries, &[("vendor/outside.clj", "(")]);
    };
    let base_jar = root.join("m2/vendor/counter/1.0/counter-1.0.jar");
    let selected_jar = root.join("m2/vendor/counter/2.0/counter-2.0.jar");
    write_jar(&base_jar, "(Z)I");
    write_jar(&selected_jar, "(J)I");

    // The editor can find a core JAR through a local CLI install's deps.edn.
    // Check must not use that fallback, even when it supplies the class.
    let install = root.join("installed");
    let bin = install.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("clojure"), "not executable").unwrap();
    fs::write(
        install.join("deps.edn"),
        r#"{:deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}}}"#,
    )
    .unwrap();
    write_jar(
        &root.join("m2/org/clojure/clojure/1.13.0-alpha11/clojure-1.13.0-alpha11.jar"),
        "(Z)I",
    );

    fs::write(
        root.join("deps.edn"),
        r#"{:paths ["src"] :mvn/local-repo "m2"
            :deps {vendor/counter {:mvn/version "1.0"}}
            :aliases {:test {:extra-deps {vendor/counter {:mvn/version "2.0"}}}}}"#,
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let source = r#"(ns demo (:import [fixtures Counter]))
(defn version {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))"#;
    fs::write(root.join("src/demo.clj"), source).unwrap();
    fs::write(root.join("classpath.txt"), "src\n").unwrap();

    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command
            .current_dir(&root)
            .env_clear()
            .env("HOME", root.join("no-home"))
            .env("PATH", &bin);
        command
    };
    let check = |args: &[&str]| {
        let out = command()
            .args(["check", "--json"])
            .args(args)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|error| panic!("expected a JSON report: {error}; output: {out:?}"));
        (out.status.code(), report)
    };
    let (status, base) = check(&[]);
    assert_eq!(status, Some(0), "{base}");
    assert_eq!(base["complete"], true, "{base}");
    let (status, selected) = check(&["--alias", "test"]);
    assert_eq!(status, Some(1), "{selected}");
    assert_eq!(selected["complete"], true);
    let [finding] = selected["diagnostics"].as_array().unwrap().as_slice() else {
        panic!("expected just the Java type mismatch: {selected}");
    };
    assert_eq!(finding["code"], "PNX2322");
    assert_eq!(finding["contract"]["name"], "fixtures.Counter/.advance");

    let incomplete = |report: &Value| {
        assert_eq!(report["complete"], false, "{report}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|finding| finding["code"] != "PNX2322"),
            "{report}"
        );
    };
    incomplete(&check(&["src/demo.clj"]).1);
    incomplete(&check(&["--classpath", "classpath.txt"]).1);

    assert_eq!(
        fs::read_to_string(root.join("src/demo.clj")).unwrap(),
        source
    );
}

#[test]
fn inferred_deps_classpath_uses_project_directories_in_manifest_order_before_jars() {
    let owned = Classpath::new("manifest-directory-priority");
    let root = &owned.0;
    let class = "fixtures/Counter";
    let jar = root.join("dep.jar");
    owned.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Z)I")],
    );
    owned.archive(&jar, &[class, "java/lang/Object"]);
    // The first declared directory is last alphabetically and contains the
    // only definition that rejects the call.
    let first = Classpath(root.join("z-classes"));
    let second = Classpath(root.join("a-classes"));
    first.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(J)I")],
    );
    second.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Z)I")],
    );
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/demo.clj"),
        "(ns demo (:import [fixtures Counter]))\n(defn run {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))",
    )
    .unwrap();
    fs::write(
        root.join("deps.edn"),
        r#"{:paths ["z-classes" "src" "a-classes"]
            :deps {vendor/counter {:local/root "dep.jar"}}}"#,
    )
    .unwrap();
    let classpath = std::env::join_paths(["z-classes", "src", "a-classes", "dep.jar"]).unwrap();
    fs::write(root.join("explicit.txt"), classpath.as_encoded_bytes()).unwrap();

    let check = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(root)
            .args(["check", "--json"])
            .args(args)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("expected a JSON report: {error}; output: {output:?}"));
        (output.status.code(), report)
    };
    for args in [&[][..], &["--classpath", "explicit.txt"]] {
        let (status, report) = check(args);
        assert_eq!(status, Some(1), "{report}");
        assert_eq!(report["complete"], true, "{report}");
        let [finding] = report["diagnostics"].as_array().unwrap().as_slice() else {
            panic!("expected one Java mismatch: {report}");
        };
        assert_eq!(finding["code"], "PNX2322", "{report}");
        assert_eq!(finding["contract"]["name"], "fixtures.Counter/.advance");
    }

    let (_, explicit_source) = check(&["src/demo.clj"]);
    assert_eq!(explicit_source["complete"], false);
    assert!(
        explicit_source["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .all(|finding| finding["code"] != "PNX2322"),
        "{explicit_source}"
    );
}

#[test]
fn extern_export_uses_java_metadata_from_the_explicit_classpath() {
    let classes = Classpath::new("export-classpath");
    let root = &classes.0;
    let class = "fixtures/Counter";
    let jar = root.join("dep.jar");
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Z)I")],
    );
    classes.archive(&jar, &[class, "java/lang/Object"]);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/demo.clj"),
        "(ns demo (:import [fixtures Counter]))\n(defn run {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))",
    )
    .unwrap();
    let classpath = std::env::join_paths(["src", "dep.jar"]).unwrap();
    fs::write(root.join("explicit.txt"), classpath.as_encoded_bytes()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(root)
        .args(["export-externs", "--json", "--classpath", "explicit.txt"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("demo/run"));
}

#[test]
fn manifest_classpath_overrides_replace_or_remove_cached_classes_without_adding_sources() {
    let classes = Classpath::new("manifest-classpath-overrides");
    let root = &classes.0;
    let class = "fixtures/Counter";
    let entries = [class, "java/lang/Object"];
    let cached = root.join("m2/vendor/counter/1.0/counter-1.0.jar");
    fs::create_dir_all(cached.parent().unwrap()).unwrap();
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Z)I")],
    );
    classes.archive(&cached, &entries);
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(J)I")],
    );
    let replacement = root.join("replacement.jar");
    classes.archive(&replacement, &entries);
    let directory = Classpath(root.join("classes"));
    directory.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(J)I")],
    );
    directory.write("java/lang/Object", None, &[], &[]);
    fs::write(directory.0.join("unexpected.clj"), "(").unwrap();
    fs::write(
        root.join("deps.edn"),
        r#"{:paths ["src"] :mvn/local-repo "m2"
            :deps {vendor/counter {:mvn/version "1.0"}}
            :aliases {:jar {:classpath-overrides {vendor/counter "replacement.jar"}}
                      :dir {:classpath-overrides {vendor/counter "classes"}}
                      :remove {:classpath-overrides {vendor/counter ""}}
                      :missing {:classpath-overrides {vendor/counter "not-cached.jar"}}
                      :invalid {:classpath-overrides {vendor/counter 1}}
                      :transitive {:classpath-overrides {vendor/other "replacement.jar"}}}}"#,
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let source = r#"(ns demo (:import [fixtures Counter]))
(defn run {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))"#;
    fs::write(root.join("src/demo.clj"), source).unwrap();
    let explicit = std::env::join_paths([Path::new("src"), &cached, &replacement]).unwrap();
    fs::write(root.join("explicit.txt"), explicit.to_str().unwrap()).unwrap();

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(root)
            .args(["check", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let checked = |args: &[&str]| {
        let output = run(args);
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("expected a JSON report: {error}; output: {output:?}"));
        (output.status.code(), report)
    };
    for args in [&[][..], &["--classpath", "explicit.txt"]] {
        let (status, report) = checked(args);
        assert_eq!(status, Some(0), "{args:?}: {report}");
        assert_eq!(report["complete"], true);
    }
    for args in [
        &["--alias", "jar"][..],
        &["--alias", "dir"],
        &["--alias", "remove", "--alias", "jar"],
    ] {
        let (status, report) = checked(args);
        assert_eq!(status, Some(1), "{args:?}: {report}");
        assert_eq!(report["complete"], true);
        assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(report["diagnostics"][0]["code"], "PNX2322");
    }
    for args in [
        &["--alias", "remove"][..],
        &["--alias", "missing"],
        &["--alias", "jar", "--alias", "remove"],
    ] {
        let (_, report) = checked(args);
        assert_eq!(report["complete"], false, "{args:?}: {report}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|finding| finding["code"] != "PNX2322")
        );
    }
    for alias in ["invalid", "transitive"] {
        let output = run(&["--alias", alias]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("use --classpath"));
    }

    let write_directory_class = |descriptor| {
        directory.write(
            class,
            Some("java/lang/Object"),
            &[],
            &[(1, "advance", descriptor)],
        );
    };
    write_directory_class("(Z)I");
    let mut session = Session::default();
    let paths = vec![directory.0.clone()];
    assert!(session.set_java_classpath(paths.clone()));
    let opened = session.check("demo.clj", source);
    assert!(opened.ok && opened.complete, "{opened:#?}");

    // Rebuilding changes the descriptor but not the classpath or Clojure source.
    write_directory_class("(J)I");
    assert!(session.refresh_java_classpath(paths));
    let refreshed = session.check("demo.clj", source);
    assert!(!refreshed.ok && refreshed.complete, "{refreshed:#?}");
    assert_eq!(findings(source, &refreshed, "PNX2322"), ["true"]);
    assert_eq!(refreshed.stats.parsed_files, 0);
    assert_eq!(refreshed.stats.reused_parses, 1);
    assert_eq!(refreshed.stats.checked_functions, 1);
}

#[test]
fn direct_project_jar_order_compares_library_namespace_before_name() {
    let classes = Classpath::new("manifest-classpath-order");
    let root = &classes.0;
    let class = "fixtures/Counter";
    for (jar, descriptor) in [("preferred.jar", "(J)I"), ("other.jar", "(Z)I")] {
        classes.write(
            class,
            Some("java/lang/Object"),
            &[],
            &[(1, "advance", descriptor)],
        );
        classes.archive(&root.join(jar), &[class, "java/lang/Object"]);
    }
    fs::write(
        root.join("deps.edn"),
        r#"{:paths ["src"] :deps {vendor/counter {:local/root "preferred.jar"}
                                  vendor-extra/counter {:local/root "other.jar"}}}"#,
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/demo.clj"),
        "(ns demo (:import [fixtures Counter]))\n(defn run {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(root)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["complete"], true, "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "PNX2322");
}

#[test]
fn session_refreshes_replaced_and_missing_archives_without_reparsing_sources() {
    let classes = Classpath::new("replaced-jar");
    let class = "fixtures/Counter";
    let entries = [class, "java/lang/Object"];
    let jar = classes.0.join("dependency.jar");
    let replacement = classes.0.join("replacement.jar");
    let paths = vec![jar.clone()];
    let source = r#"(ns demo (:import [fixtures Counter]))
(defn version {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c true))"#;
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(J)I")],
    );
    classes.archive(&jar, &entries);

    let mut session = Session::default();
    assert!(session.set_java_classpath(paths.clone()));
    let first = session.check("demo.clj", source);
    assert!(first.complete, "{first:#?}");
    assert_eq!(findings(source, &first, "PNX2322"), ["true"]);

    assert!(!session.set_java_classpath(paths.clone()));
    let warm = session.check("demo.clj", source);
    assert_eq!(warm.stats.reused_functions, 1);
    assert_eq!(warm.stats.checked_functions, 0);

    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Z)I")],
    );
    classes.archive(&replacement, &entries);
    let original = fs::metadata(&jar).unwrap();
    assert_eq!(original.len(), fs::metadata(&replacement).unwrap().len());
    #[cfg(unix)]
    fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(original.modified().unwrap())
        .unwrap();
    fs::rename(&replacement, &jar).unwrap();
    #[cfg(unix)]
    assert_eq!(
        original.modified().unwrap(),
        fs::metadata(&jar).unwrap().modified().unwrap()
    );
    assert!(session.set_java_classpath(paths.clone()));
    let replaced = session.check("demo.clj", source);
    assert!(replaced.ok && replaced.complete, "{replaced:#?}");
    assert_eq!(replaced.stats.reused_parses, 1);
    assert_eq!(replaced.stats.checked_functions, 1);

    fs::remove_file(&jar).unwrap();
    assert!(session.set_java_classpath(paths.clone()));
    let missing = session.check("demo.clj", source);
    assert!(!missing.complete, "{missing:#?}");
    assert_eq!(missing.stats.checked_functions, 1);
    assert!(!session.set_java_classpath(paths.clone()));
    let still_missing = session.check("demo.clj", source);
    assert_eq!(still_missing.stats.reused_functions, 1);

    classes.archive(&jar, &entries);
    assert!(session.set_java_classpath(paths));
    let restored = session.check("demo.clj", source);
    assert!(restored.ok && restored.complete, "{restored:#?}");
    assert_eq!(restored.stats.reused_parses, 1);
    assert_eq!(restored.stats.checked_functions, 1);
}

#[test]
fn session_resolves_shadowed_classes_in_classpath_order() {
    let classes = Classpath::new("ordered-jars");
    let class = "fixtures/Counter";
    let entries = [class, "java/lang/Object"];
    let first_jar = classes.0.join("first.jar");
    let second_jar = classes.0.join("second.jar");
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(J)I")],
    );
    classes.archive(&first_jar, &entries);
    classes.write(
        class,
        Some("java/lang/Object"),
        &[],
        &[(1, "advance", "(Ljava/lang/String;)I")],
    );
    classes.archive(&second_jar, &entries);
    let source = r#"(ns demo (:import [fixtures Counter]))
(defn version {:t/sig '[t/any :-> int?]} [^Counter c] (.advance c "one"))"#;

    let mut session = Session::default();
    session.set_java_classpath(vec![first_jar.clone(), second_jar.clone()]);
    let first = session.check("demo.clj", source);
    assert_eq!(findings(source, &first, "PNX2322"), ["\"one\""]);
    session.set_java_classpath(vec![second_jar, first_jar]);
    let reordered = session.check("demo.clj", source);
    assert!(reordered.ok && reordered.complete, "{reordered:#?}");
    assert_eq!(reordered.stats.checked_functions, 1);
}

#[test]
fn jvm_metadata_remains_available_across_a_large_session() {
    let classes = Classpath::new("index-capacity");
    let mut source = String::from("(ns index-capacity)\n");
    for index in 0..300 {
        classes.write(
            &format!("fixtures/Indexed{index}"),
            Some("java/lang/Object"),
            &[],
            &[
                (0x0001, "<init>", "()V"),
                (0x0001, "read", "(J)I"),
                (0x0009, "parse", "(J)I"),
            ],
        );
        writeln!(
            source,
            "(defn probe-{index} {{:t/sig '[:-> t/any]}} [] \
             [(.read (new fixtures.Indexed{index}) 1) (fixtures.Indexed{index}/parse 1)])"
        )
        .unwrap();
    }

    let mut session = classes.session();
    let cold = session.check("index_capacity.clj", &source);
    assert!(
        cold.ok && cold.complete && cold.diagnostics.is_empty(),
        "{:?}",
        &cold.diagnostics[..cold.diagnostics.len().min(5)]
    );
    assert_eq!(cold.stats.checked_functions, 300);
    let warm = session.check("index_capacity.clj", &source);
    assert!(warm.complete && warm.diagnostics.is_empty());
    assert_eq!(warm.stats.reused_functions, 300);

    // A different file cannot reuse the previous function results. Check both
    // the first and the last class, including argument validation.
    let revisit = r#"(ns revisit)
(defn invalid-first {:t/sig '[:-> t/any]} [] (.read (new fixtures.Indexed0) "first"))
(defn invalid-last {:t/sig '[:-> t/any]} [] (fixtures.Indexed299/parse "last"))"#;
    let checked = session.check("revisit.clj", revisit);
    assert_eq!(checked.stats.checked_functions, 2);
    assert_eq!(
        findings(revisit, &checked, "PNX2322"),
        ["\"first\"", "\"last\""]
    );
    assert_eq!(checked.diagnostics.len(), 2, "{checked:#?}");
}

#[test]
fn unavailable_classes_do_not_exhaust_the_jvm_index() {
    let classes = Classpath::new("index-misses");
    classes.write(
        "fixtures/Readable",
        Some("java/lang/Object"),
        &[],
        &[(0x0001, "read", "(J)I")],
    );
    let mut missing = String::from("(ns missing-classes)\n");
    for index in 0..270 {
        // A malformed local class is an unavailable lookup without a scan
        // through all installed JDK archives.
        fs::write(classes.0.join(format!("fixtures/Missing{index}.class")), []).unwrap();
        writeln!(
            missing,
            "(defn check-{index} {{:t/sig '[t/any :-> t/any]}} [^fixtures.Missing{index} value] \
             (.read value 1))"
        )
        .unwrap();
    }
    let mut session = classes.session();
    let unresolved = session.check("missing_classes.clj", &missing);
    assert!(!unresolved.complete);
    assert!(
        unresolved
            .diagnostics
            .iter()
            .all(|finding| finding.severity == "warning")
    );
    assert_eq!(findings(&missing, &unresolved, "PNX9001").len(), 270);

    let source = r#"(ns available)
(defn read-value {:t/sig '[t/any :-> int?]} [^fixtures.Readable value] (.read value 1))"#;
    let available = session.check("available.clj", source);
    assert!(available.ok && available.complete, "{available:#?}");
    assert!(available.diagnostics.is_empty(), "{available:#?}");
}

#[test]
fn missing_members_are_errors_only_for_proven_receivers_with_metadata() {
    let classes = Classpath::new("absence");
    classes.write(
        "java/lang/String",
        Some("java/lang/Object"),
        &[],
        &[(0x0401, "substring", "(I)Ljava/lang/String;")],
    );
    classes.write("fixtures/Incomplete", Some("missing/Parent"), &[], &[]);
    let source = r#"(ns demo (:import [fixtures Incomplete]))
(defn exact {:t/sig '[:-> t/any]} [] (.subtring "hello" 1))
(defn reflective {:t/sig '[t/any :-> t/any]} [^String value] (.subtring value 1))
(defn incomplete {:t/sig '[t/any :-> t/any]} [^Incomplete value] (.subtring value 1))"#;
    let report = classes.session().check("demo.clj", source);
    assert_eq!(
        findings(source, &report, "PNX2339"),
        [".subtring"],
        "{report:#?}"
    );
    let rows = report
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.span.start.line(),
                finding.severity,
                finding
                    .suggestions
                    .first()
                    .map(|edit| edit.replacement.as_str()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            (2, "error", Some(".substring")),
            (3, "warning", Some(".substring")),
            (4, "warning", None),
        ],
        "{report:#?}"
    );
}
