//! Templates on `File`.

mod common;
use common::Project;

const SITES: &str = r#"
local sites = {
  { names = { "blog.example.org", "www.example.org" }, port = 443, tls = true },
  { names = { "docs.example.org" }, tls = false },
}
local settings = { keepalive_timeout = 65, client_max_body_size = "16m", gzip = "on" }
caravel.core.File{
  path = "OUT/sites.conf",
  template = "templates/sites.conf.tmpl",
  vars = { sites = sites, settings = settings },
}
"#;

const SITES_TEMPLATE: &str = r#"<%# one server per site %>
<% for key, value in settings do %>
<%= key %> <%= value %>;
<% end %>
<% for _, site in ipairs(sites) do %>
server {
  listen <%= site.port or 80 %>;
  server_name <%= table.concat(site.names, " ") %>;
  <% if site.tls then %>
  ssl_certificate /etc/ssl/<%= site.names[1] %>.pem;
  <% end %>
}
<% end %>
"#;

const SITES_RENDERED: &str = "client_max_body_size 16m;
gzip on;
keepalive_timeout 65;
server {
  listen 443;
  server_name blog.example.org www.example.org;
  ssl_certificate /etc/ssl/blog.example.org.pem;
}
server {
  listen 80;
  server_name docs.example.org;
}
";

fn sites() -> Project {
    Project::new(&[
        ("Caravel.toml", ""),
        ("init.cvl", SITES),
        ("templates/sites.conf.tmpl", SITES_TEMPLATE),
    ])
}

#[test]
fn renders_then_reports_no_change() {
    let p = sites();
    let check = p.check();
    assert_eq!(check.ok().counts(), (0, 0, 1, 0, 0));
    assert!(
        check.output.contains("+keepalive_timeout 65;"),
        "{}",
        check.output
    );
    assert!(!p.out_exists("sites.conf"));

    assert_eq!(p.apply().ok().counts(), (0, 1, 0, 0, 0));
    assert_eq!(p.out("sites.conf"), SITES_RENDERED);
    for _ in 0..3 {
        assert_eq!(p.apply().ok().counts(), (1, 0, 0, 0, 0));
    }
}

#[test]
fn reordering_the_code_that_builds_data_is_not_a_change() {
    let p = sites();
    p.apply().ok();
    p.write(
        "init.cvl",
        &SITES.replace(
            r#"local settings = { keepalive_timeout = 65, client_max_body_size = "16m", gzip = "on" }"#,
            r#"local settings = {}
settings.gzip = "on"
settings.client_max_body_size = "16m"
settings.keepalive_timeout = 65"#,
        ),
    );
    assert_eq!(p.apply().ok().counts(), (1, 0, 0, 0, 0));
}

#[test]
fn pairs_is_ordered_in_manifests_too() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
local t = {}
for _, k in ipairs({ "zeta", "alpha", "mid", "beta" }) do t[k] = true end
t[2], t[1] = true, true
local seen = {}
for key in pairs(t) do table.insert(seen, tostring(key)) end
caravel.core.File{ path = "OUT/order", content = table.concat(seen, " ") }
"#,
        ),
    ]);
    p.apply().ok();
    assert_eq!(p.out("order"), "1 2 alpha beta mid zeta");
}

#[test]
fn a_template_change_triggers_on_change_once() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
local function note() caravel.core.Exec{ command = "echo ran >> OUT/log" } end
for _, name in ipairs({ "a", "b" }) do
  caravel.core.File{ path = "OUT/" .. name, template = "t.tmpl", vars = { name = name }, on_change = note }
end
"#,
        ),
        ("t.tmpl", "v1 <%= name %>\n"),
    ]);
    p.apply().ok();
    p.apply().ok();
    assert_eq!(p.out("log"), "ran\n");
    p.write("t.tmpl", "v2 <%= name %>\n");
    p.apply().ok();
    assert_eq!(p.out("log"), "ran\nran\n");
    assert_eq!(p.out("a"), "v2 a\n");
}

#[test]
fn facts_json_validate_command_and_mode() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
caravel.core.File{
  path = "OUT/app.json",
  template = "app.tmpl",
  vars = { config = { workers = 4, names = { "a", "b" } }, shout = string.upper },
  validate = "grep -q workers %s",
  mode = "0640",
}
"#,
        ),
        (
            "app.tmpl",
            r#"<%= to_json(config) %> <%= shout(facts.role) %>"#,
        ),
    ]);
    p.fact("role.yaml", "role: web\n");
    p.apply().ok();
    assert_eq!(p.out("app.json"), r#"{"names":["a","b"],"workers":4} WEB"#);
    assert_eq!(p.out_mode("app.json"), 0o640);

    // A rendering the validator rejects never replaces the good file.
    p.write("app.tmpl", "broken");
    p.apply().fails_with("validation failed");
    assert!(p.out("app.json").contains("workers"));
}

#[test]
fn mistakes_name_the_template_line_and_stop_the_run() {
    let p = Project::new(&[("Caravel.toml", "")]);
    let manifest = |params: &str| {
        format!(
            "caravel.core.File{{ path = \"OUT/f\", {params} }}\ncaravel.core.File{{ path = \"OUT/after\" }}"
        )
    };
    p.write("t.tmpl", "first\nsecond <%= missing %>\n");
    p.write("nil.tmpl", "<%= t.absent %>\n");
    p.write("table.tmpl", "\n\n<%= t %>\n");
    p.write("open.tmpl", "ok\n<% if true then\n");
    for (params, message) in [
        (
            r#"template = "t.tmpl""#,
            "t.tmpl:2: 'missing' is not defined",
        ),
        (
            r#"template = "nil.tmpl", vars = { t = {} }"#,
            "nil.tmpl:1: <%= %> has no value",
        ),
        (
            r#"template = "table.tmpl", vars = { t = {} }"#,
            "table.tmpl:3: <%= %> was given a table",
        ),
        (r#"template = "open.tmpl""#, "line 2: <% is never closed"),
        (r#"template = "gone.tmpl""#, "reading template"),
        (
            r#"template = "t.tmpl", content = "x""#,
            "only one of content, source and template",
        ),
        (
            r#"template = "t.tmpl", source = "t.tmpl""#,
            "only one of content, source and template",
        ),
        (
            r#"content = "x", vars = {}"#,
            "vars is only used with template",
        ),
        (
            r#"template = "t.tmpl", vars = { "positional" }"#,
            "keys of vars must be names",
        ),
    ] {
        p.write("init.cvl", &manifest(params));
        let run = p.apply();
        run.fails_with(message);
        assert!(!p.out_exists("f") && !p.out_exists("after"), "{params}");
        assert_eq!(run.counts().3, 1, "{params}");
    }
}

#[test]
fn templates_cannot_reach_the_manifest_or_declare_resources() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
secretive = "global"
caravel.core.File{ path = "OUT/f", template = "t.tmpl" }
"#,
        ),
    ]);
    for code in [
        "<%= secretive %>",
        "<% caravel.core.File{ path = 'OUT/x' } %>",
        "<% os.time() %>",
    ] {
        p.write("t.tmpl", code);
        p.apply().fails_with("is not defined");
    }
}

#[test]
fn validate_finds_broken_templates_that_nothing_uses() {
    let p = sites();
    p.run(&["project", "validate", "."]).ok();
    p.write("templates/unused.tmpl", "<% for %>");
    p.run(&["project", "validate", "."])
        .fails_with("unused.tmpl");
}

#[test]
fn a_template_cannot_declare_or_reload_resources() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("t.tmpl", "<% act() %>\n"),
        (
            "init.cvl",
            r#"
local function act() caravel.core.File{ path = "OUT/inner" } end
caravel.core.File{ path = "OUT/outer", template = "t.tmpl", vars = { act = act } }
"#,
        ),
    ]);
    let run = p.apply();
    run.fails_with("File at init.cvl:3: a resource cannot be declared");
    assert_eq!(run.counts(), (0, 0, 0, 1, 0));
    assert!(!p.out_exists("inner") && !p.out_exists("outer"));
}
