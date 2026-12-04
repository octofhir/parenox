use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

pub struct Snapshot {
    result_id: String,
    data: Vec<usize>,
}

impl Snapshot {
    pub fn new(data: Vec<usize>) -> Self {
        static NEXT_RESULT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            result_id: NEXT_RESULT_ID.fetch_add(1, Ordering::Relaxed).to_string(),
            data,
        }
    }

    pub fn response(&self, previous_result_id: Option<&str>) -> Value {
        if previous_result_id == Some(self.result_id.as_str()) {
            json!({"resultId":self.result_id,"edits":[]})
        } else {
            json!({"resultId":self.result_id,"data":self.data})
        }
    }

    pub fn update(&mut self, data: Vec<usize>, previous_result_id: Option<&str>) -> Value {
        if self.data == data {
            return self.response(previous_result_id);
        }
        let next = Self::new(data);
        let response = if previous_result_id == Some(self.result_id.as_str()) {
            next.delta(&self.data)
        } else {
            next.response(None)
        };
        *self = next;
        response
    }

    fn delta(&self, before: &[usize]) -> Value {
        // LSP edits splice the relative integer stream. A token boundary
        // need not coincide with the beginning or end of an edit.
        let start = before
            .iter()
            .zip(&self.data)
            .take_while(|(old, new)| old == new)
            .count();
        let shared_tail = before[start..]
            .iter()
            .rev()
            .zip(self.data[start..].iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let delete_count = before.len() - start - shared_tail;
        let inserted = &self.data[start..self.data.len() - shared_tail];
        let mut edit = json!({"start":start,"deleteCount":delete_count});
        if !inserted.is_empty() {
            edit["data"] = json!(inserted);
        }
        json!({"resultId":self.result_id,"edits":[edit]})
    }
}
