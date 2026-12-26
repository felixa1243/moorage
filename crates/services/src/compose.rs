use std::collections::{BTreeMap, BTreeSet};

use domain::{
    ComposeService, ContainerAction, ContainerStatus, ContainerSummary, Dependency,
    DependencyCondition,
};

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

/// What rebuilding a container takes, from the labels Compose put on it.
pub(crate) fn compose_service(labels: &BTreeMap<String, String>) -> Option<ComposeService> {
    let label = |name: &str| {
        let value = labels.get(&format!("com.docker.compose.{name}"));
        value.filter(|v| !v.is_empty()).cloned()
    };
    let list = |name| {
        let value = label(name).unwrap_or_default();
        let parts = value.split(',').filter(|part| !part.is_empty());
        parts.map(String::from).collect::<Vec<_>>()
    };
    Some(ComposeService {
        project: label("project")?,
        service: label("service")?,
        directory: label("project.working_dir")?,
        files: list("project.config_files"),
        env_files: list("project.environment_file"),
    })
}

/// A project's containers, each after those of the services it depends on.
pub(crate) fn start_order<'a>(
    containers: &'a [ContainerSummary],
    project: &str,
) -> Vec<&'a ContainerSummary> {
    let mut left = members(containers, project).collect::<Vec<_>>();
    let mut order = Vec::new();
    while !left.is_empty() {
        let waits = |c: &&ContainerSummary| {
            c.compose_depends_on.iter().any(|needs| {
                left.iter()
                    .any(|other| other.compose_service.as_ref() == Some(&needs.service))
            })
        };
        // In a cycle every container waits: take the last, so that the loop ends.
        let next = left.iter().position(|c| !waits(c));
        order.push(left.remove(next.unwrap_or(left.len() - 1)));
    }
    order
}

fn members<'a>(
    containers: &'a [ContainerSummary],
    project: &str,
) -> impl Iterator<Item = &'a ContainerSummary> {
    containers
        .iter()
        .filter(move |c| c.compose_project.as_deref() == Some(project))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DependencyState {
    Met,
    Waiting,
    Failed,
}

/// Whether what a started service needs has happened.
pub(crate) fn dependency_state(
    containers: &[ContainerSummary],
    project: &str,
    needs: &Dependency,
) -> DependencyState {
    use DependencyState::*;
    let of_service = members(containers, project)
        .filter(|c| c.compose_service.as_ref() == Some(&needs.service) && !c.compose_oneoff);
    let mut state = Met;
    for container in of_service {
        let exited = matches!(
            container.status,
            ContainerStatus::Exited | ContainerStatus::Dead
        );
        // Docker's status text is the only part of a listing that tells health and exit code.
        let text = &container.status_text;
        let one = match needs.condition {
            DependencyCondition::Started => Met,
            DependencyCondition::Healthy if text.contains("(healthy)") => Met,
            DependencyCondition::Healthy if text.contains("(health:") && !exited => Waiting,
            DependencyCondition::Healthy => Failed,
            DependencyCondition::Completed if !exited => Waiting,
            DependencyCondition::Completed if text.starts_with("Exited (0)") => Met,
            DependencyCondition::Completed => Failed,
        };
        match one {
            Failed => return Failed,
            Waiting => state = Waiting,
            Met => {}
        }
    }
    state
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

    fn service(name: &str, needs: &[(&str, DependencyCondition)]) -> ContainerSummary {
        ContainerSummary {
            compose_project: Some("shop".into()),
            compose_service: Some(name.into()),
            compose_depends_on: needs
                .iter()
                .map(|(service, condition)| Dependency {
                    service: (*service).into(),
                    condition: *condition,
                })
                .collect(),
            status: ContainerStatus::Exited,
            ..container(name)
        }
    }

    #[test]
    fn compose_labels_tell_how_to_rebuild() {
        let labels = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (format!("com.docker.compose.{k}"), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut all = labels(&[
            ("project", "shop"),
            ("service", "web"),
            ("project.working_dir", "/srv/shop"),
            ("project.config_files", "/srv/shop/a.yml,/srv/shop/b.yml"),
        ]);
        let expected = ComposeService {
            project: "shop".into(),
            service: "web".into(),
            directory: "/srv/shop".into(),
            files: vec!["/srv/shop/a.yml".into(), "/srv/shop/b.yml".into()],
            env_files: Vec::new(),
        };
        assert_eq!(compose_service(&all), Some(expected));
        all.remove("com.docker.compose.project.working_dir");
        assert_eq!(compose_service(&all), None);
    }

    #[test]
    fn services_start_after_what_they_depend_on() {
        use DependencyCondition::Started;
        let list = [
            service("api", &[("db", Started), ("cache", Started)]),
            service("cache", &[]),
            service("db", &[("cache", Started)]),
            // A cycle, which Compose forbids, still lists everything once.
            service("x", &[("y", Started)]),
            service("y", &[("x", Started)]),
        ];
        let order: Vec<&str> = start_order(&list, "shop")
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(order, ["cache", "db", "api", "y", "x"]);
    }

    #[test]
    fn a_dependency_is_met_by_its_condition() {
        use DependencyCondition::*;
        let state = |status, text: &str, condition| {
            let mut db = service("db", &[]);
            db.status = status;
            db.status_text = text.into();
            let needs = Dependency {
                service: "db".into(),
                condition,
            };
            dependency_state(&[db], "shop", &needs)
        };
        use ContainerStatus::{Exited, Running};
        let wait = DependencyState::Waiting;
        let met = DependencyState::Met;
        let failed = DependencyState::Failed;
        assert_eq!(state(Running, "Up 1 second", Started), met);
        assert_eq!(state(Running, "Up (health: starting)", Healthy), wait);
        assert_eq!(state(Running, "Up 9 seconds (healthy)", Healthy), met);
        assert_eq!(state(Running, "Up 9 seconds (unhealthy)", Healthy), failed);
        assert_eq!(state(Running, "Up 9 seconds", Healthy), failed);
        assert_eq!(state(Exited, "Exited (1) 1 second ago", Healthy), failed);
        assert_eq!(state(Running, "Up 1 second", Completed), wait);
        assert_eq!(state(Exited, "Exited (0) 1 second ago", Completed), met);
        assert_eq!(state(Exited, "Exited (2) 1 second ago", Completed), failed);
        // A service without a container, such as an optional one, is not waited for.
        let gone = Dependency {
            service: "gone".into(),
            condition: Healthy,
        };
        assert_eq!(dependency_state(&[], "shop", &gone), met);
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
