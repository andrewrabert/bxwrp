use std::path::Path;

use anyhow::Context as _;

pub fn render_message(template: &str, config: &minijinja::Value) -> anyhow::Result<String> {
    let env = base_env();
    env.render_str(template, minijinja::context! { config })
        .with_context(|| format!("template {template:?}"))
}

fn base_env() -> minijinja::Environment<'static> {
    let mut env = minijinja::Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
    env
}

/// Facts about the running bxwrp process that tool templates can name.
#[derive(Clone, serde::Serialize)]
pub struct RunInfo {
    #[serde(rename = "bxwrp_exe")]
    exe: String,
    #[serde(rename = "bxwrp_pid")]
    pid: u32,
    #[serde(rename = "bxwrp_cwd")]
    cwd: String,
}

impl RunInfo {
    /// Every variable a tool template may name, and what it holds.
    pub(crate) const VARIABLES: [(&'static str, &'static str); 3] = [
        ("bxwrp_exe", "the path of the running bxwrp executable"),
        ("bxwrp_pid", "the running bxwrp's process ID"),
        ("bxwrp_cwd", "the directory bxwrp runs in"),
    ];

    pub fn current(cwd: &Path) -> anyhow::Result<Self> {
        let exe = std::env::current_exe().context("the bxwrp executable")?;
        Ok(Self {
            exe: utf8(&exe, "bxwrp_exe")?,
            pid: std::process::id(),
            cwd: utf8(cwd, "bxwrp_cwd")?,
        })
    }

    pub fn render(&self, template: &str) -> anyhow::Result<String> {
        let env = base_env();
        let parsed = env
            .template_from_str(template)
            .with_context(|| format!("template {template:?}"))?;
        for variable in &parsed.undeclared_variables(false) {
            anyhow::ensure!(
                Self::VARIABLES.iter().any(|(name, _)| name == variable),
                "template {template:?} names {{{{ {variable} }}}}; \
                 only {{{{ bxwrp_exe }}}}, {{{{ bxwrp_pid }}}}, and {{{{ bxwrp_cwd }}}} exist",
            );
        }
        parsed
            .render(minijinja::Value::from(minijinja::value::Serde(self)))
            .with_context(|| format!("template {template:?}"))
    }
}

fn utf8(path: &Path, name: &str) -> anyhow::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("{name}: {} is not UTF-8", path.display()))
}

#[derive(serde::Serialize)]
struct FillContext<'a> {
    value: &'a serde_json::Value,
    #[serde(flatten)]
    run: &'a RunInfo,
}

/// An arg's `args` or `default`, by whether an element names `{{ value }}`.
pub enum ArgsTemplate {
    /// No element names `{{ value }}`: the argv, rendered.
    Fixed(Vec<String>),
    Value(ValueTemplate),
}

impl ArgsTemplate {
    /// Elements that do not name `{{ value }}` are rendered now; the rest
    /// are rendered by [`ValueTemplate::fill`].
    pub(crate) fn new(elements: Vec<String>, run: &RunInfo) -> anyhow::Result<Self> {
        let env = base_env();
        let mut takes_value = false;
        let mut rendered = Vec::with_capacity(elements.len());
        for element in elements {
            let template = env
                .template_from_str(&element)
                .with_context(|| format!("template {element:?}"))?;
            let variables = template.undeclared_variables(false);
            for variable in &variables {
                anyhow::ensure!(
                    variable == "value"
                        || RunInfo::VARIABLES.iter().any(|(name, _)| name == variable),
                    "template {element:?} names {{{{ {variable} }}}}; \
                     only {{{{ value }}}}, {{{{ bxwrp_exe }}}}, {{{{ bxwrp_pid }}}}, \
                     and {{{{ bxwrp_cwd }}}} exist",
                );
            }
            if variables.contains("value") {
                takes_value = true;
                rendered.push(element);
            } else {
                rendered.push(
                    template
                        .render(minijinja::Value::from(minijinja::value::Serde(run)))
                        .with_context(|| format!("template {element:?}"))?,
                );
            }
        }
        Ok(if takes_value {
            Self::Value(ValueTemplate {
                elements: rendered,
                run: run.clone(),
            })
        } else {
            Self::Fixed(rendered)
        })
    }
}

/// Argv elements, at least one of which names `{{ value }}`.
#[derive(Clone)]
pub struct ValueTemplate {
    elements: Vec<String>,
    run: RunInfo,
}

impl ValueTemplate {
    /// The argv for a caller's argument, which `{{ value }}` holds as the JSON value it is.
    pub fn fill(&self, value: &serde_json::Value) -> anyhow::Result<Vec<String>> {
        let env = base_env();
        let context = FillContext {
            value,
            run: &self.run,
        };
        self.elements
            .iter()
            .map(|element| {
                env.render_str(
                    element,
                    minijinja::Value::from(minijinja::value::Serde(&context)),
                )
                .with_context(|| format!("template {element:?}"))
            })
            .collect()
    }
}
