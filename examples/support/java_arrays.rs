use std::fmt::Write as _;

pub(super) const FILE_COUNT: usize = 512;

pub(super) fn write_functions(source: &mut String, index: usize, functions: usize, typed: bool) {
    let mut definition = |name: &str, domain: &str, body: &str| {
        if typed {
            writeln!(source, "(defn {name} {{:t/sig '[:-> {domain}]}} [] {body})").unwrap();
        } else {
            writeln!(source, "(defn {name} [] {body})").unwrap();
        }
    };
    if index == 0 {
        definition("edit-call", "int?", "(Math/abs (aget (int-array [-5]) 0))");
    }
    for function in (index..functions).step_by(FILE_COUNT) {
        let (domain, body) = match function % 5 {
            0 => ("int?", "(Math/abs (aget (int-array [-5]) 0))"),
            1 => ("int?", "(Math/abs (alength (int-array [5])))"),
            2 => ("t/any", "(String/valueOf (aget (char-array [\\a]) 0))"),
            3 => ("t/any", "(String/valueOf (aget (object-array [\"a\"]) 0))"),
            _ => (
                "int?",
                "(let [values (long-array [-20])] (Math/abs (aget values 0)))",
            ),
        };
        definition(&format!("call-{function}"), domain, body);
    }
}
