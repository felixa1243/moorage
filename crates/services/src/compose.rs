use std::collections::{BTreeMap, BTreeSet};

use domain::{ContainerAction, ContainerStatus, ContainerSummary};

/// A line of the container list.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// The counts cover the whole project, also what a filter hides: its buttons act on all of it.
    Project {
        name: String,
        running: usize,
        total: usize,
        collapsed: bool,
    },
    /// Index into the containers.
    Container(usize),
}

/// Projects by name, each followed by its visible containers, then the ungrouped containers.
pub fn rows(
    containers: &[ContainerSummary],
    visible: &[usize],
    collapsed: &BTreeSet<String>,
) -> Vec<Row> {
    let mut projects: BTreeMap<&str, Vec<Row>> = BTreeMap::new();
    let mut ungrouped = Vec::new();
    for &i in visible {
        match &containers[i].compose_project {
            Some(name) => projects.entry(name).or_default().push(Row::Container(i)),
            None => ungrouped.push(Row::Container(i)),
        }
    }
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for container in containers {
        if let Some(name) = &container.compose_project {
            let (running, total) = counts.entry(name).or_default();
            *running += usize::from(container.status == ContainerStatus::Running);
            *total += 1;
        }
    }
    let mut rows = Vec::new();
    for (name, children) in projects {
        let (running, total) = counts[name];
        let collapsed = collapsed.contains(name);
        rows.push(Row::Project {
            name: name.into(),
            running,
            total,
            collapsed,
        });
        if !collapsed {
            rows.extend(children);
        }
    }
    rows.extend(ungrouped);
    rows
}

/// What starting or stopping a whole project does to one container; `None` if nothing.
pub fn project_action(container: &ContainerSummary, start: bool) -> Option<ContainerAction> {
    use ContainerStatus::*;
    match (&container.status, start) {
        // Starting it would run its command, such as a migration, once more.
        _ if start && container.compose_oneoff => None,
        (Created | Exited, true) => Some(ContainerAction::Start),
        (Paused, true) => Some(ContainerAction::Unpause),
        (Running | Paused | Restarting, false) => Some(ContainerAction::Stop),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::container;

    fn containers() -> Vec<ContainerSummary> {
        let list = [
            ("api", Some("web"), ContainerStatus::Running),
            ("db", Some("data"), ContainerStatus::Exited),
            ("solo", None, ContainerStatus::Running),
            ("ui", Some("web"), ContainerStatus::Exited),
        ];
        list.map(|(id, project, status)| ContainerSummary {
            compose_project: project.map(Into::into),
            status,
            ..container(id)
        })
        .into()
    }

    fn project(name: &str, running: usize, total: usize, collapsed: bool) -> Row {
        Row::Project {
            name: name.into(),
            running,
            total,
            collapsed,
        }
    }

    #[test]
    fn groups_by_compose_project() {
        let expected = [
            project("data", 0, 1, false),
            Row::Container(1),
            project("web", 1, 2, false),
            Row::Container(0),
            Row::Container(3),
            Row::Container(2),
        ];
        let rows = rows(&containers(), &[0, 1, 2, 3], &BTreeSet::new());
        assert_eq!(rows, expected);
    }

    #[test]
    fn collapsed_project_hides_children() {
        let expected = [
            project("data", 0, 1, false),
            Row::Container(1),
            project("web", 1, 2, true),
            Row::Container(2),
        ];
        let collapsed = BTreeSet::from(["web".to_string()]);
        assert_eq!(rows(&containers(), &[0, 1, 2, 3], &collapsed), expected);
    }

    #[test]
    fn filtered_out_project_is_omitted() {
        // `ui` is hidden but still counted.
        let expected = [
            project("web", 1, 2, false),
            Row::Container(0),
            Row::Container(2),
        ];
        assert_eq!(rows(&containers(), &[0, 2], &BTreeSet::new()), expected);
    }

    #[test]
    fn one_off_containers_are_stopped_but_not_started() {
        let one_off = |status| ContainerSummary {
            compose_oneoff: true,
            status,
            ..container("migrate")
        };
        for status in [ContainerStatus::Exited, ContainerStatus::Paused] {
            assert_eq!(project_action(&one_off(status), true), None);
        }
        let stop = project_action(&one_off(ContainerStatus::Running), false);
        assert_eq!(stop, Some(ContainerAction::Stop));
    }
}
