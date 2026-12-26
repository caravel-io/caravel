//! Modules in projects, run with the real binary.

mod common;

use common::Project;

const CONFIG: &str = "[modules]\nweb = { path = \"modules/web\" }\n";

const SITE: &str = r#"
local names = require("lib/names")

--- A website.
export type Params = {
  --- Its name.
  name: string,
  port: number?,
  --- A page of the project's own.
  page: Path?,
  on: ("yes" | "no")?,
}

export type Returns = {
  --- The configuration file.
  path: string,
  --- Say that it was reloaded.
  reload: () -> (),
}

return function(p: Params): Returns
  local reload = caravel.core.Exec{
    name = "reload " .. p.name,
    command = "echo reloaded >>OUT/log",
    manual = true,
  }
  local conf = caravel.core.File{
    path = "OUT/" .. names.file(p.name),
    template = "templates/site.tmpl",
    vars = { name = p.name, port = p.port or 80 },
    on_change = reload.run,
  }
  if p.page then
    caravel.core.File{ path = "OUT/" .. p.name .. ".html", source = p.page }
  end
  return { path = conf.path, reload = reload.run }
end
"#;

fn project(init: &str) -> Project {
    Project::new(&[
        ("Caravel.toml", CONFIG),
        ("init.cvl", init),
        ("files/page.html", "the page\n"),
        ("modules/web/Site.cvl", SITE),
        (
            "modules/web/lib/names.cvl",
            "return { file = function(name) return name .. '.conf' end }",
        ),
        (
            "modules/web/templates/site.tmpl",
            "<%= name %> on <%= port %>\n",
        ),
    ])
}

#[test]
fn a_module_finds_its_own_files_and_the_projects() {
    let p = project(
        r#"
        local site = caravel.web.Site{
          name = "a",
          page = "files/page.html",
          on_change = function()
            caravel.core.File{ path = "OUT/changed", content = "x" }
          end,
        }
        assert(site.changed)
        assert(site.path:find("a.conf"))
        "#,
    );
    let run = p.check();
    run.ok();
    assert!(!p.out_exists("a.conf"));
    assert!(run.output.contains("in web.Site a"), "{}", run.output);

    let run = p.apply();
    run.ok();
    assert_eq!(p.out("a.conf"), "a on 80\n");
    assert_eq!(p.out("a.html"), "the page\n");
    assert_eq!(p.out("log"), "reloaded\n");
    assert!(p.out_exists("changed"));
    let conf = run.report["resources"].as_array().unwrap().iter();
    let conf: Vec<_> = (conf.filter(|r| r["within"][0] == "web.Site a"))
        .map(|r| (r["type"].as_str().unwrap(), r["file"].as_str().unwrap()))
        .collect();
    // The Exec that ran because of the change was declared by the site too.
    assert_eq!(conf.len(), 4, "{conf:?}");
    assert!(conf.iter().all(|(_, file)| *file == "modules/web/Site.cvl"));

    // Nothing left to do, so its on_change does not run.
    std::fs::remove_file(p.root("out/changed")).unwrap();
    p.write(
        "init.cvl",
        r#"
        local site = caravel.web.Site{
          name = "a",
          page = "files/page.html",
          on_change = function() error("not changed") end,
        }
        assert(not site.changed)
        "#,
    );
    let run = p.apply();
    run.ok();
    assert_eq!(run.counts().1, 0, "{}", run.output);
}

/// A method that a module returns works as one of its own, such as in `on_change`.
#[test]
fn a_module_can_return_methods() {
    let p = project(
        r#"
        local site = caravel.web.Site{ name = "a" }
        caravel.core.File{ path = "OUT/x", content = "x", on_change = site.reload }
        "#,
    );
    p.apply().ok();
    // Once for both.
    assert_eq!(p.out("log"), "reloaded\n");
}

#[test]
fn mistakes_say_where_they_are() {
    for (init, message) in [
        (
            "caravel.web.Site{}",
            "web.Site at init.cvl:1: name is required",
        ),
        ("caravel.web.Site()", "it takes a table"),
        (
            "caravel.web.Site{ name = 'a', prot = 1 }",
            "unknown field `prot`, expected one of `name`, `port`",
        ),
        (
            "caravel.web.Site{ name = 'a', port = '80' }",
            "port must be a number",
        ),
        (
            "caravel.web.Site{ name = 'a', on = 'maybe' }",
            r#"on must be "yes" or "no""#,
        ),
        ("caravel.web.Page{}", "caravel.web has no 'Page'"),
        ("caravel.nginx.Site{}", "there is no module 'nginx'"),
        (
            "print(caravel.web.Site{ name = 'a' }.pth)",
            "web.Site has no 'pth'",
        ),
        (
            "caravel.web.Site{ name = 'no/such/folder' }",
            "in web.Site no/such/folder at init.cvl:1",
        ),
        (
            "caravel.web.Site{ name = 'a' }\ncaravel.web.Site{ name = 'a' }",
            "modules/web/Site.cvl:27, in web.Site a at init.cvl:1",
        ),
    ] {
        project(init).apply().fails_with(message);
    }
}

#[test]
fn a_broken_module_says_what_is_wrong() {
    let params = "export type Params = {}\n";
    let ret = |body: &str| format!("{params}return function(p: Params) {body} end");
    for (code, message) in [
        ("return 1".to_string(), "it needs `export type Params"),
        ("export type Params = { a: strng }".into(), "no type strng"),
        (params.into(), "must end with `return function"),
        (ret("return { a = 1 }"), "it needs `export type Returns"),
        (
            ret("local x = p.nme"),
            "modules/web/Site.cvl:2: p has no 'nme'",
        ),
        (ret("error('too odd')"), "too odd"),
        (ret("local x = nil + 1"), "modules/web/Site.cvl:2"),
        (
            format!("caravel.core.File{{ path = 'OUT/x' }}\n{}", ret("")),
            "as a module loads",
        ),
        (
            format!(
                "export type Returns = {{ a: string }}\n{}",
                ret("return {}")
            ),
            "a is required",
        ),
        (
            "export type Params = { on_change: string }\nreturn print".into(),
            "has on_change already",
        ),
        ("x = = 1".into(), "Params"),
    ] {
        let p = project("caravel.web.Site{}");
        p.write("modules/web/Site.cvl", &code);
        let run = p.apply();
        run.fails_with(message);
        assert!(!p.out_exists("x"));
    }

    let p = project("");
    p.write("Caravel.toml", "[modules]\nweb = { path = \"nowhere\" }\n");
    p.apply().fails_with("module web in Caravel.toml");
    p.write(
        "Caravel.toml",
        "[modules]\ncore = { path = \"modules/web\" }\n",
    );
    p.apply().fails_with("part of Caravel");
}

#[test]
fn modules_can_use_each_other() {
    let p = project("caravel.shop.Shop{ name = \"a\" }");
    p.write(
        "Caravel.toml",
        "[modules]\nshop = { path = \"../shop\" }\nweb = { path = \"modules/web\" }\n",
    );
    // Beside the project, as when working on a module of its own.
    p.write(
        "../shop/Shop.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.web.Site{ name = p.name } end",
    );
    let run = p.apply();
    run.ok();
    assert_eq!(p.out("a.conf"), "a on 80\n");
    assert!(
        run.output.contains("in shop.Shop a > web.Site a"),
        "{}",
        run.output
    );

    // One that uses itself has no end.
    p.write(
        "../shop/Shop.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.shop.Shop{ name = p.name } end",
    );
    p.apply().fails_with("shop.Shop");
}

#[test]
fn a_new_module_works_and_shows_in_editors_and_docs() {
    let p = Project::new(&[
        ("Caravel.toml", "# mine\nentrypoint = \"init.cvl\"\n"),
        ("init.cvl", "caravel.my_app.Thing{ name = \"x\" }"),
    ]);
    p.run(&["module", "new", "my_app", "Thing"]).ok();
    p.run(&["module", "new", "my_app", "Other"]).ok();
    p.run(&["module", "new", "my_app", "Other"])
        .fails_with("already exists");
    p.run(&["module", "new", "my-app", "Thing"])
        .fails_with("small letters");
    p.run(&["module", "new", "my_app", "thing"])
        .fails_with("starting with a capital");
    let config = p.read("Caravel.toml");
    assert!(config.starts_with("# mine\n"), "{config}");
    assert_eq!(config.matches("my_app").count(), 2, "{config}");

    p.run(&["project", "validate", "."]).ok();
    p.check().ok();
    let types = p.run(&["editor", "types"]);
    types.ok();
    assert!(types.output.contains("Thing: (params: my_app_ThingParams)"));
    assert!(
        types
            .output
            .contains("--- Describe each parameter above it.")
    );
    let docs = p.run(&["module", "docs", "my_app"]);
    assert!(docs.output.contains("## caravel.my_app.Thing"));
    // The header is for whoever writes the module, not for its users.
    assert!(!docs.output.contains("Guide:"), "{}", docs.output);
    let code = p.read("modules/my_app/Thing.cvl");
    assert!(code.contains("/guide/modules/") && !code.contains("MODULE"));
    p.run(&["module", "docs", "nope"]).fails_with("no module");

    // A broken one leaves editors with the rest.
    p.write(
        "modules/my_app/Thing.cvl",
        "export type Params = { a: strng }",
    );
    let types = p.run(&["editor", "types"]);
    types.ok();
    assert!(types.output.contains("no type strng") && types.output.contains("FileParams"));
    p.run(&["project", "validate", "."])
        .fails_with("no type strng");
}

/// What a module is given is as secret as in the manifest.
#[test]
fn secrets_stay_masked_in_modules() {
    let p = project("");
    p.secrets(&["web1"], "");
    p.edit(
        "data/web1.cvl",
        "return { word = caravel.encrypt(\"hunter2222\") }",
    )
    .ok();
    p.write(
        "init.cvl",
        "local d = require(\"data/web1\")\ncaravel.web.Site{ name = d.word }",
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.ok();
    assert!(!run.output.contains("hunter2222"), "{}", run.output);
    assert_eq!(p.out_mode("hunter2222.conf"), 0o600);
    p.write(
        "init.cvl",
        "local d = require(\"data/web1\")\ncaravel.web.Site{ name = 'a', on = d.word }",
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.fails_with("on must be");
    assert!(!run.output.contains("hunter2222"), "{}", run.output);
}

/// The files in the guide, which are named in bold above each.
#[test]
fn the_guide_builds_a_working_module() {
    let guide = include_str!("../docs/src/guide/modules.md");
    let mut files = vec![("Caravel.toml", CONFIG.replace("web", "apache"))];
    for part in guide.split("\n**`").skip(1) {
        let Some((name, rest)) = part.split_once("`**\n\n```") else {
            continue;
        };
        let (_, code) = rest.split_once('\n').unwrap();
        let (code, _) = code.split_once("\n```\n").unwrap();
        let code = code.replace("/etc/apache2/sites-enabled/", "OUT/");
        files.push((name, code + "\n"));
    }
    assert_eq!(files.len(), 4, "{files:?}");
    let files: Vec<(&str, &str)> = files.iter().map(|(n, c)| (*n, c.as_str())).collect();
    let p = Project::new(&files);
    p.run(&["project", "validate", "."]).ok();

    // Without the package and service, which need root.
    let init = p.read("init.cvl");
    let (_, site) = init.split_once("caravel.apache").unwrap();
    let site = site.replace("apache.reload", "function() end");
    p.write("init.cvl", &format!("caravel.apache{site}"));
    p.apply().ok();
    assert_eq!(
        p.out("example.com.conf"),
        "<VirtualHost *:80>\n  ServerName example.com\n  ServerAlias www.example.com\n  \
         DocumentRoot /srv/example\n  <Directory /srv/example>\n    \
         Require all granted\n  </Directory>\n</VirtualHost>\n"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let run = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(identity)
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "git {args:?}: {error}");
}

#[test]
fn a_built_page_is_linked_once_it_is_pushed() {
    let p = project("");
    let build = || p.run(&["module", "build", "web"]);
    let link = "[Documentation](https://github.com/me/x/blob/main/modules/web/docs/Site.md)";
    let linked = || {
        let types = p.run(&["editor", "types"]);
        types.ok();
        types.output.contains(link)
    };

    assert!(build().ok().output.contains("web.Site has no example"));
    let page = p.read("modules/web/docs/Site.md");
    assert!(page.contains("# caravel.web.Site") && page.contains("| `port` | number |"));
    assert!(build().ok().output.contains("unchanged"));
    assert!(!linked());

    let base = p.root("repo");
    git(&base, &["init", "-q", "-b", "main"]);
    git(
        &base,
        &["remote", "add", "origin", "git@github.com:me/x.git"],
    );
    git(&base, &["add", "."]);
    git(&base, &["commit", "-q", "-m", "x"]);
    assert!(!linked());
    // What a push leaves behind.
    git(&base, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&base, &["branch", "-q", "-u", "origin/main"]);
    assert!(linked());
}

#[test]
fn building_leaves_the_pages_of_others_alone() {
    let p = project("");
    p.write("modules/web/docs/notes.md", "mine");
    p.write(
        "modules/web/docs/Old.md",
        "<!-- Generated by `caravel module build`. Do not edit. -->\n",
    );
    p.run(&["module", "build", "web"]).ok();
    assert_eq!(p.read("modules/web/docs/notes.md"), "mine");
    assert!(!p.root("repo/modules/web/docs/Old.md").exists());

    p.write("modules/web/docs/Site.md", "mine");
    p.run(&["module", "build", "web"])
        .fails_with("was not made by this command");
    assert_eq!(p.read("modules/web/docs/Site.md"), "mine");
}
