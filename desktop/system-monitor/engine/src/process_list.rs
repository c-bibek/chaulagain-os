// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The processes of one sample in PID order, and the rows shown of them:
//! filtered by owner and search text, sorted by a column.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use danphe_base::Signal;
use danphe_base::i18n::{format, tr};
use danphe_base::locale::Locale;

use crate::fileutil::file_name;
use crate::metrics::ProcessRecord;
use crate::proc_reader::ProcReader;
use crate::textutil;

/// The columns a list sorts by.
pub const COLUMNS: [&str; 6] = ["name", "cpu", "memory", "read", "write", "pid"];

struct State {
    processes: Vec<Rc<ProcessRecord>>,
    rows: Vec<usize>,
    search: String,
    all_users: bool,
    sort_column: String,
    ascending: bool,
}

pub struct ProcessList {
    state: RefCell<State>,
    uid: u32,
    /// After the rows or their data changed.
    pub changed: Signal<()>,
    pub sorting_changed: Signal<()>,
}

impl Default for ProcessList {
    fn default() -> Self {
        ProcessList::new()
    }
}

fn matches(process: &ProcessRecord, query: &str) -> bool {
    textutil::contains_ignoring_case(&process.name, query)
        || textutil::contains_ignoring_case(&process.display_name, query)
        || textutil::contains_ignoring_case(&process.command, query)
        || textutil::contains_ignoring_case(&process.user, query)
        || process.pid.to_string().contains(query)
}

impl ProcessList {
    pub fn new() -> ProcessList {
        ProcessList {
            state: RefCell::new(State {
                processes: Vec::new(),
                rows: Vec::new(),
                search: String::new(),
                all_users: false,
                sort_column: "cpu".to_owned(),
                ascending: false,
            }),
            // SAFETY: getuid cannot fail.
            uid: unsafe { libc::getuid() },
            changed: Signal::new(),
            sorting_changed: Signal::new(),
        }
    }

    /// Takes processes sorted by PID.
    pub fn apply(&self, processes: Vec<ProcessRecord>) {
        self.state.borrow_mut().processes = processes.into_iter().map(Rc::new).collect();
        self.update();
    }

    /// The process with the PID in the sample, shown or not.
    pub fn find(&self, pid: i32) -> Option<Rc<ProcessRecord>> {
        let state = self.state.borrow();
        let index = state.processes.partition_point(|process| process.pid < pid);
        state.processes.get(index).filter(|process| process.pid == pid).cloned()
    }

    pub fn processes(&self) -> Vec<Rc<ProcessRecord>> {
        self.state.borrow().processes.clone()
    }

    pub fn search(&self) -> String {
        self.state.borrow().search.clone()
    }

    pub fn set_search(&self, search: &str) {
        if self.state.borrow().search == search {
            return;
        }
        self.state.borrow_mut().search = search.to_owned();
        self.update();
    }

    pub fn all_users(&self) -> bool {
        self.state.borrow().all_users
    }

    pub fn set_all_users(&self, all_users: bool) {
        if self.state.borrow().all_users == all_users {
            return;
        }
        self.state.borrow_mut().all_users = all_users;
        self.update();
    }

    pub fn sort_column(&self) -> String {
        self.state.borrow().sort_column.clone()
    }

    pub fn ascending(&self) -> bool {
        self.state.borrow().ascending
    }

    /// A column sorts names and PIDs up and the rest down; again, the
    /// other way.
    pub fn sort_by(&self, column: &str) {
        let ascending = {
            let state = self.state.borrow();
            if state.sort_column == column { !state.ascending } else { column == "name" || column == "pid" }
        };
        self.set_sorting(column, ascending);
    }

    pub fn set_sorting(&self, column: &str, ascending: bool) {
        if !COLUMNS.contains(&column) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.ascending = ascending;
            state.sort_column = column.to_owned();
        }
        self.update();
        self.sorting_changed.fire();
    }

    pub fn count(&self) -> usize {
        self.state.borrow().rows.len()
    }

    /// Nothing past the end.
    pub fn at(&self, row: usize) -> Option<Rc<ProcessRecord>> {
        let state = self.state.borrow();
        state.rows.get(row).map(|&index| state.processes[index].clone())
    }

    /// The row showing the process, when it is shown.
    pub fn index_of(&self, pid: i32) -> Option<usize> {
        let state = self.state.borrow();
        state.rows.iter().position(|&index| state.processes[index].pid == pid)
    }

    /// A process's own program, as named among an application's processes.
    pub fn program_name(process: &ProcessRecord) -> String {
        // The kernel cuts a process name to 15 bytes; the program or script
        // it runs names it in full. A login shell's "-bash" names nothing.
        let executable = process.executable.strip_suffix(" (deleted)").unwrap_or(&process.executable);
        let mut name = process.name.clone();
        for path in [process.program.as_str(), executable] {
            let candidate = file_name(path);
            if !candidate.is_empty() && !candidate.starts_with('-') {
                name = candidate.to_owned();
                break;
            }
        }

        if process.helper_type.is_empty() {
            return name;
        }
        format(&tr("{name} ({helper})"), &[("name", &name), ("helper", &ProcReader::helper_name(&process.helper_type))])
    }

    fn accepts(state: &State, uid: u32, process: &ProcessRecord) -> bool {
        if !state.all_users && process.uid != uid {
            return false;
        }

        let query = textutil::trimmed(&state.search);
        if query.is_empty() {
            return true;
        }
        matches(process, &query) || process.members.iter().any(|member| matches(member, &query))
    }

    fn less_than(column: &str, locale: &Locale, left: &ProcessRecord, right: &ProcessRecord) -> bool {
        match column {
            "name" => {
                if left.display_name == right.display_name {
                    return left.pid < right.pid;
                }
                locale.compare(&left.display_name, &right.display_name) == Ordering::Less
            }
            "pid" => left.pid < right.pid,
            _ => {
                let value = |process: &ProcessRecord| match column {
                    "cpu" => process.cpu,
                    "memory" => process.memory as f64,
                    "read" => process.read_rate,
                    _ => process.write_rate,
                };
                let (first, second) = (value(left), value(right));
                if first == second {
                    return left.pid < right.pid;
                }
                first < second
            }
        }
    }

    fn update(&self) {
        {
            let mut state = self.state.borrow_mut();
            let rows: Vec<usize> = (0..state.processes.len())
                .filter(|&index| ProcessList::accepts(&state, self.uid, &state.processes[index]))
                .collect();
            let locale = Locale::system();
            let column = state.sort_column.clone();
            let ascending = state.ascending;
            let processes = &state.processes;
            // Descending order is ascending order turned around, ties
            // included: a stable sort by "less than", either way round.
            let less = |left: usize, right: usize| {
                if ascending {
                    ProcessList::less_than(&column, &locale, &processes[left], &processes[right])
                } else {
                    ProcessList::less_than(&column, &locale, &processes[right], &processes[left])
                }
            };
            let mut rows = rows;
            rows.sort_by(|&left, &right| {
                if less(left, right) {
                    Ordering::Less
                } else if less(right, left) {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            });
            state.rows = rows;
        }
        self.changed.fire();
    }
}
