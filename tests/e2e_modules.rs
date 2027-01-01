//! Modules in projects, run with the real binary.

mod common;

use common::Project;

const CONFIG: &str = "[dependencies]\nweb = { path = \"modules/web\" }\n";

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
    on_demand = true,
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
fn a_resource_is_called_by_its_name_before_its_path() {
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nm = { path = \"m\" }\n"),
        (
            "m/Folder.cvl",
            "export type Params = { name: string?, path: string }\n\nreturn function(p: Params)\n  caravel.core.File{ path = p.path }\nend",
        ),
        (
            "init.cvl",
            "caravel.m.Folder{ name = \"shop\", path = \"OUT/a\" }\ncaravel.m.Folder{ path = \"OUT/b\" }",
        ),
    ]);
    let run = p.apply();
    let out = p.root("out").display().to_string();
    run.ok()
        .says(&format!("File {out}/a (created) in m.Folder shop\n"));
    run.says(&format!("File {out}/b (created) in m.Folder\n"));
}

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
        (
            "caravel.web.Site(nil)",
            "web.Site at init.cvl:1: name is required",
        ),
        ("caravel.web.Site('a')", "it takes a table"),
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
        (ret("x = = 1"), "modules/web/Site.cvl:2"),
    ] {
        let p = project("caravel.web.Site{}");
        p.write("modules/web/Site.cvl", &code);
        let run = p.apply();
        run.fails_with(message);
        assert!(!p.out_exists("x"));
    }

    let p = project("");
    p.write(
        "Caravel.toml",
        "[dependencies]\nweb = { path = \"nowhere\" }\n",
    );
    p.apply().fails_with("module web in Caravel.toml");
    p.write(
        "Caravel.toml",
        "[dependencies]\ncore = { path = \"modules/web\" }\n",
    );
    p.apply().fails_with("part of Caravel");
}

#[test]
fn modules_can_use_each_other() {
    let p = project("caravel.shop.Shop{ name = \"a\" }");
    p.write(
        "Caravel.toml",
        "[dependencies]\nshop = { path = \"../shop\" }\nweb = { path = \"modules/web\" }\n",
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

    // One that uses itself has no end, by way of another or not, and also if each has another name.
    p.write(
        "../shop/Shop.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.web.Site{ name = p.name } end",
    );
    let site = p.read("modules/web/Site.cvl");
    p.write(
        "modules/web/Site.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.shop.Shop{ name = p.name } end",
    );
    let run = p.apply();
    run.fails_with("uses itself without an end");
    assert!(run.output.lines().count() < 10, "{}", run.output);
    p.write("modules/web/Site.cvl", &site);
    p.write(
        "../shop/Shop.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.shop.Shop{ name = p.name .. 'x' } end",
    );
    p.apply().fails_with("uses itself without an end");
    p.write(
        "../shop/Shop.cvl",
        "export type Params = { name: string }\n\
         return function(p: Params) caravel.shop.Shop{ name = p.name } end",
    );
    let run = p.apply();
    run.fails_with("uses itself without an end");
    assert_eq!(
        run.output.matches("in shop.Shop a").count(),
        2,
        "{}",
        run.output
    );
}

#[test]
fn a_new_module_works_and_shows_in_editors_and_docs() {
    let p = Project::new(&[
        ("Caravel.toml", "# mine\nmanifest = \"init.cvl\"\n"),
        ("init.cvl", "caravel.my_app.Thing{ name = \"x\" }"),
    ]);
    p.run(&["module", "new-resource", "my_app.Thing"]).ok();
    p.run(&["module", "new-resource", "my_app.Other"]).ok();
    p.run(&["module", "new-resource", "my_app.Other"])
        .fails_with("already exists");
    p.run(&["module", "new-resource", "my-app.Thing"])
        .fails_with("small letters");
    p.run(&["module", "new-resource", "my_app.thing"])
        .fails_with("starting with a capital");
    let config = p.read("Caravel.toml");
    assert!(config.starts_with("# mine\n"), "{config}");
    assert_eq!(config.matches("my_app").count(), 2, "{config}");

    p.run(&["lint", "."]).ok();
    p.check().ok();
    let types = p.run(&["editor", "types"]);
    types.ok();
    assert!(
        types
            .output
            .contains("Thing: ((params: my_app_ThingParams)")
    );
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
    p.run(&["lint", "."]).fails_with("no type strng");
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
        "local d = require(\"data/web1\").unseal()\ncaravel.web.Site{ name = d.word }",
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.ok();
    assert!(!run.output.contains("hunter2222"), "{}", run.output);
    assert_eq!(p.out_mode("hunter2222.conf"), 0o644);
    p.write(
        "init.cvl",
        "local d = require(\"data/web1\").unseal()\ncaravel.web.Site{ name = 'a', on = d.word }",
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
    // The last one is for a module in a repository of its own.
    let (name, own) = files.pop().unwrap();
    assert_eq!((name, files.len()), ("Caravel.toml", 5), "{files:?}");
    let files: Vec<(&str, &str)> = files.iter().map(|(n, c)| (*n, c.as_str())).collect();
    let p = Project::new(&files);
    p.run(&["lint", "."]).ok();

    // Without the package and service, which need root.
    let init = p.read("init.cvl");
    let (_, site) = init.split_once("caravel.apache").unwrap();
    let (site, _) = site.split_once("\n}\n").unwrap();
    p.write("init.cvl", &format!("caravel.apache{site}\n}}\n"));
    p.apply().ok();
    assert_eq!(
        p.out("example.com.conf"),
        "<VirtualHost *:80>\n  ServerName example.com\n  ServerAlias www.example.com\n  \
         DocumentRoot /srv/example\n  <Directory /srv/example>\n    \
         Require all granted\n  </Directory>\n</VirtualHost>\n"
    );

    for file in ["VirtualHost.cvl", "templates/vhost.conf.tmpl"] {
        p.write(file, &p.read(&format!("modules/apache/{file}")));
    }
    p.write("Caravel.toml", &own);
    p.run(&["module", "build"]).ok();
    assert!(p.root("repo/docs/VirtualHost.md").exists());
    assert_eq!(p.apply().ok().counts().1, 0);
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

const MINE: &str = "# mine\nmanifest = \"init.cvl\"\n";

const MOTD: &str = r#"
--- A banner.
export type Params = {
  --- What to say.
  text: string,
}
return function(p: Params)
  caravel.core.File{ path = "OUT/motd", template = "templates/motd.tmpl", vars = { text = p.text } }
end
"#;

/// A project, and beside it a repository with the module `motd` at v1.
fn with_repository() -> (Project, String) {
    let p = Project::new(&[
        ("Caravel.toml", MINE),
        ("init.cvl", "caravel.motd.Banner{ text = \"hi\" }"),
        ("../motd/Caravel.toml", "[module]\nname = \"motd\"\n"),
        (
            "../motd/init.cvl",
            "caravel.motd.Banner{ text = \"example\" }",
        ),
        ("../motd/Banner.cvl", MOTD),
        ("../motd/templates/motd.tmpl", "1: <%= text %>\n"),
    ]);
    let dir = p.root("motd");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    git(&dir, &["tag", "-a", "-m", "v1", "v1"]);
    let address = dir.to_str().unwrap().to_string();
    (p, address)
}

fn release(p: &Project, template: &str, tag: &str) {
    p.write("../motd/templates/motd.tmpl", template);
    let dir = p.root("motd");
    git(&dir, &["commit", "-q", "-a", "-m", tag]);
    git(&dir, &["tag", tag]);
}

#[test]
fn a_module_from_git_stays_at_its_commit_until_it_is_updated() {
    let (p, address) = with_repository();
    let run = p.run(&["module", "add", &address, "--tag", "v1"]);
    let output = &run.ok().output;
    assert!(output.contains("added motd v1 ("), "{output}");
    assert!(output.contains("use it as caravel.motd.Banner"), "{output}");
    let config = p.read("Caravel.toml");
    assert!(config.starts_with(MINE), "{config}");
    assert!(config.contains(&format!("motd = {{ git = \"{address}\", tag = \"v1\" }}")));
    p.run(&["module", "add", &address, "--tag", "v1"])
        .fails_with("there is a module motd");

    let run = p.apply();
    run.ok();
    assert_eq!(p.out("motd"), "1: hi\n");
    let file = run.report["resources"][0]["location"].to_string() + &run.report.to_string();
    assert!(file.contains("motd@v1/Banner.cvl"), "{file}");

    // Someone moves the tag. Nothing changes here until an update, and nothing is downloaded.
    release(&p, "2: <%= text %>\n", "v2");
    git(&p.root("motd"), &["tag", "-f", "v1"]);
    assert_eq!(p.apply().ok().counts().1, 0);

    p.write("Caravel.toml", &config.replace("\"v1\"", "\"v2\""));
    let wanted =
        "motd is v2 in Caravel.toml but v1 in Caravel.lock; run `caravel module update motd`";
    p.apply().fails_with(wanted);
    p.run(&["lint", "."]).fails_with(wanted);
    let run = p.run(&["module", "update"]);
    assert!(
        run.ok().output.contains("updated: motd v1 ("),
        "{}",
        run.output
    );
    let run = p.run(&["module", "update", "motd"]);
    assert!(run.ok().output.contains("unchanged: motd v2 ("));
    p.run(&["lint", "."]).ok();

    // Every host runs what is in the lock file, and needs the server only once.
    std::fs::remove_dir_all(p.root("cache")).unwrap();
    p.apply().ok();
    assert_eq!(p.out("motd"), "2: hi\n");
    std::fs::rename(p.root("motd"), p.root("away")).unwrap();
    p.apply().ok();
    std::fs::remove_dir_all(p.root("cache")).unwrap();
    p.apply().fails_with("module motd v2 (");

    // What is no longer used leaves the lock file.
    p.write("Caravel.toml", "");
    p.run(&["module", "update"]).ok();
    assert!(!p.read("Caravel.lock").contains("motd"));
}

/// What is newer, and what an update means for those who use the module.
#[test]
fn an_update_says_what_is_different() {
    let (p, address) = with_repository();
    let dir = p.root("motd");
    let commit = |tag: &str| {
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", tag]);
        git(&dir, &["tag", tag]);
    };
    git(&dir, &["tag", "v1.0.0"]);
    p.run(&["module", "add", &address, "--tag", "v1.0.0"]).ok();
    let outdated = |more: &[&str]| p.run(&[&["module", "outdated"], more].concat());
    assert!(
        outdated(&[])
            .ok()
            .output
            .contains("motd: v1.0.0, nothing newer")
    );

    let banner = MOTD
        .replace(
            "  text: string,",
            "  text: string | number,\n  --- Its color.\n  color: string,",
        )
        .replace("p.text }", "tostring(p.text) }");
    p.write("../motd/Banner.cvl", &banner);
    p.write("../motd/Site.cvl", SITE);
    commit("v1.1.0");
    std::fs::remove_file(dir.join("Site.cvl")).unwrap();
    commit("v2.0.0-rc1");

    let before = (p.read("Caravel.toml"), p.read("Caravel.lock"));
    let run = outdated(&[]);
    assert!(
        run.ok().output.contains("motd: v1.0.0 -> v1.1.0"),
        "{}",
        run.output
    );
    let json = outdated(&["motd", "--output", "json"]);
    assert!(
        json.ok().output.contains("\"newer\": \"v1.1.0\""),
        "{}",
        json.output
    );
    outdated(&["other"]).fails_with("there is no module \"other\"");
    assert_eq!(before, (p.read("Caravel.toml"), p.read("Caravel.lock")));

    let move_to = |old: &str, new: &str| {
        p.write("Caravel.toml", &p.read("Caravel.toml").replace(old, new));
        p.run(&["module", "update"])
    };
    let run = move_to("v1.0.0", "v1.1.0");
    for line in [
        "  motd.Banner: the parameter color is new (string), and required",
        "  motd.Banner: the parameter text is ",
        "  motd.Site is new",
    ] {
        assert!(run.ok().output.contains(line), "{line}: {}", run.output);
    }
    let run = move_to("v1.1.0", "v2.0.0-rc1");
    assert!(
        run.ok().output.contains("  motd.Site is gone"),
        "{}",
        run.output
    );
    assert!(!run.output.contains("motd.Banner:"), "{}", run.output);

    // One that cannot be reached is said, and is a failure.
    std::fs::rename(&dir, p.root("away")).unwrap();
    outdated(&[]).fails_with("motd: ");
}

/// `apache` uses `php`, which uses `motd`. A project has to list all of them.
#[test]
fn adding_a_module_offers_those_that_it_needs() {
    let (p, motd) = with_repository();
    let repository = |name: &str, needs: &str| {
        let module = format!("[module]\nname = \"{name}\"\n\n[dependencies]\n{needs}\n");
        p.write(&format!("../{name}/Caravel.toml"), &module);
        p.write(&format!("../{name}/Site.cvl"), SITE);
        p.write(&format!("../{name}/lib/names.cvl"), "return {}");
        let dir = p.root(name);
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "one"]);
        git(&dir, &["tag", "v1"]);
        dir.to_str().unwrap().to_string()
    };
    let line =
        |name: &str, address: &str| format!("{name} = {{ git = \"{address}\", tag = \"v1\" }}");
    let php = repository("php", &line("motd", &motd));
    let needs = format!("{}\nown = {{ path = \"own\" }}", line("php", &php));
    let apache = repository("apache", &needs);
    let add = |more: &[&str]| p.run(&[&["module", "add", &apache, "--tag", "v1"], more].concat());

    // Without a terminal nobody can answer, so it is only said.
    let run = add(&[]);
    let output = &run.ok().output;
    assert!(
        output.contains("apache uses the module php, which is not in Caravel.toml"),
        "{output}"
    );
    assert!(output.contains(&line("php", &php)), "{output}");
    assert!(!p.read("Caravel.toml").contains("php"));

    p.write("Caravel.toml", MINE);
    let run = add(&["--yes"]);
    let output = &run.ok().output;
    for name in ["apache", "php", "motd"] {
        assert!(output.contains(&format!("added {name} v1 (")), "{output}");
        assert!(
            p.read("Caravel.lock")
                .contains(&format!("[dependencies.{name}]"))
        );
    }
    assert!(
        output.contains("it is in a folder beside apache"),
        "{output}"
    );
    let config = p.read("Caravel.toml");
    assert!(config.contains(&line("php", &php)) && config.contains(&line("motd", &motd)));
    assert!(!config.contains("own ="), "{config}");
    p.run(&["lint", "."]).ok();

    // One that is there in another version stays as it is.
    git(&p.root("php"), &["tag", "v2"]);
    p.write(
        "Caravel.toml",
        &format!(
            "[dependencies]\n{}\n",
            line("php", &php).replace("v1", "v2")
        ),
    );
    let run = add(&["--yes"]);
    let output = &run.ok().output;
    assert!(
        output.contains("apache was made with another php than the one in"),
        "{output}"
    );
    assert!(p.read("Caravel.toml").contains("tag = \"v2\""));

    // One that cannot be had is an error, which says who wants it.
    std::fs::rename(p.root("php"), p.root("away")).unwrap();
    p.write("Caravel.toml", "");
    add(&["--yes"]).fails_with("adding php, which apache uses");
}

/// `caravel.extras` comes with Caravel, also without a project, and for those in Rust it runs itself.
#[cfg(feature = "extras")]
#[test]
fn the_extras_are_there() {
    let p = Project::new(&[(
        "init.cvl",
        "caravel.core.File{ path = 'OUT/x.conf' }\n\
         local block = caravel.extras.FileBlock{ path = 'OUT/x.conf', name = 'b', content = 'x' }\n\
         assert(block.changed)\n\
         caravel.extras.LogRotate{ name = 'not-there', ensure = 'absent' }",
    )]);
    p.apply().ok().says("extras.FileBlock").says("2 changed");
    assert!(p.out("x.conf").contains("# BEGIN b"));
    p.run(&["module", "docs", "extras"])
        .ok()
        .says("caravel.extras.Tidy");
    p.run(&["editor", "types"]).ok().says("JsonSetting");
    p.write("Caravel.toml", "");
    p.run(&["module", "build", "extras"])
        .fails_with("extras is part of Caravel");
    // The examples of the guide.
    let guide = include_str!("../docs/src/guide/extras.md");
    let mut blocks = guide.split("```lua,ignore\n").skip(1).peekable();
    assert!(blocks.peek().is_some());
    for (i, block) in blocks.enumerate() {
        let (code, _) = block.split_once("```").unwrap();
        let name = format!("example{i}.cvl");
        p.write(&name, code);
        p.run(&["lint", &name]).ok();
    }
}

#[test]
fn nothing_else_can_be_called_extras() {
    let (p, address) = with_repository();
    p.write(
        "Caravel.toml",
        &format!("[dependencies]\nextras = {{ git = \"{address}\", tag = \"v1\" }}\n"),
    );
    p.run(&["module", "update"])
        .fails_with("only https://github.com/caravel-io/caravel-extras can be called");
    p.write(
"mine/Banner.cvl",
"export type Params = { text: string }\nreturn function(p: Params)\n  caravel.core.File{ path = \"OUT/motd\", content = p.text }\nend\n",
);
    p.write(
        "Caravel.toml",
        "[dependencies]\nextras = { path = \"mine\" }\n",
    );
    p.apply()
        .fails_with("only the caravel-extras repository can be called");
    // Someone who works on the real one.
    p.write("mine/Caravel.toml", "[module]\nname = \"extras\"\n");
    p.write("init.cvl", "caravel.extras.Banner{ text = \"hi\" }");
    p.apply().ok();
}

#[test]
fn a_module_can_follow_a_branch_or_be_in_a_folder() {
    let (p, address) = with_repository();
    p.write("../motd/more/web/Site.cvl", SITE);
    p.write("../motd/more/web/lib/names.cvl", "return {}");
    p.write("../motd/more/web/docs/Site.md", "x");
    let dir = p.root("motd");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "more"]);

    let add = |more: &[&str]| p.run(&[&["module", "add", &address], more].concat());
    add(&["--branch", "main"]).ok();
    add(&["--branch", "main", "--dir", "more/web"]).fails_with("choose a name with --name");
    add(&["--branch", "main", "--dir", "more/web", "--name", "web"]).ok();
    assert!(p.read("Caravel.toml").contains("dir = \"more/web\""));
    let types = p.run(&["editor", "types"]);
    assert!(types.ok().output.contains("web_SiteParams"));

    release(&p, "3: <%= text %>\n", "v3");
    p.apply().ok();
    assert_eq!(p.out("motd"), "1: hi\n");
    p.run(&["module", "update", "motd"]).ok();
    p.apply().ok();
    assert_eq!(p.out("motd"), "3: hi\n");

    // Its files are not for changing here.
    p.run(&["module", "build", "motd"]).fails_with("comes from");
    p.run(&["module", "new-resource", "motd.Other"])
        .fails_with("comes from");
}

#[test]
fn mistakes_about_versions_are_explained() {
    let (p, address) = with_repository();
    let add = |more: &[&str]| p.run(&[&["module", "add", &address], more].concat());
    add(&[]).fails_with("--tag");
    add(&["--tag", "v1", "--branch", "main"]).fails_with("cannot be used with");
    add(&["--tag", "v9"]).fails_with("has no tag v9");
    add(&["--branch", "v1"]).fails_with("has no branch v1");
    add(&["--rev", "abc"]).fails_with("full commit");
    add(&["--rev", &"a".repeat(40)]).fails_with("git fetch failed");
    add(&["--tag", "v1", "--dir", "../x"]).fails_with("must be a path below");
    p.run(&["module", "update", "motd"])
        .fails_with("no module \"motd\" from git");
    assert_eq!(p.read("Caravel.toml"), MINE);
    assert!(!p.root("repo/Caravel.lock").exists());

    // It moved out of the project, to a repository of its own.
    p.write(
        "Caravel.toml",
        "[dependencies]\nmotd = { path = \"motd\" }\n",
    );
    add(&["--tag", "v1"])
        .fails_with("motd is in Caravel.toml already, with a path; delete that line");
    p.write("Caravel.toml", "[module]\nname = \"motd\"\n");
    add(&["--tag", "v1"]).fails_with("motd is this module itself");

    for (source, message) in [
        ("{ git = \"x\" }", "one of tag, branch and rev"),
        ("{ git = \"x\", tag = \"a\", rev = \"b\" }", "one of tag"),
        ("{ git = \"http://x/y\", tag = \"a\" }", "not encrypted"),
        ("{ path = \"x\", tag = \"a\" }", "go with git"),
        (
            "{ path = \"x\", git = \"y\", tag = \"a\" }",
            "needs one of path, git and server",
        ),
        ("{}", "needs one of path, git and server"),
        ("{ git = \"x\", tag = \"a\" }", "not in Caravel.lock"),
    ] {
        p.write(
            "Caravel.toml",
            &format!("[dependencies]\nmotd = {source}\n"),
        );
        p.apply().fails_with(message);
    }

    // One that needs a newer Caravel.
    p.write(
        "../motd/Caravel.toml",
        "caravel = \">=99\"\n[module]\nname = \"motd\"\nnew = 1\n",
    );
    release(&p, "x", "v4");
    p.write("Caravel.toml", "");
    add(&["--tag", "v4"]).fails_with("this code needs caravel >=99");
}

#[test]
fn a_repository_can_be_a_module_with_an_example() {
    let (p, _) = with_repository();
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"));
        let output = command.args(args).current_dir(p.root("motd")).output();
        let output = output.unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{text}{output:?}");
        text
    };
    run(&["apply", "."]);
    assert_eq!(p.out("motd"), "1: example\n");
    run(&["module", "build"]);
    assert!(
        p.read("../motd/docs/Banner.md")
            .contains("caravel.motd.Banner")
    );
    run(&["module", "new-resource", "motd.Other"]);
    assert!(p.root("motd/Other.cvl").exists());
    assert_eq!(
        p.read("../motd/Caravel.toml"),
        "[module]\nname = \"motd\"\n"
    );
    assert!(run(&["editor", "types"]).contains("motd_BannerParams"));

    p.write(
        "../motd/Caravel.toml",
        "[module]\nname = \"motd\"\n[dependencies]\nmotd = { path = \"x\" }\n",
    );
    p.run(&["apply", "../motd"])
        .fails_with("is this module itself");
}

/// In a git hook, git says which repository it is about.
#[test]
fn downloading_in_a_git_hook_leaves_the_project_alone() {
    let (p, address) = with_repository();
    p.run(&["module", "add", &address, "--tag", "v1"]).ok();
    std::fs::remove_dir_all(p.root("cache")).unwrap();
    let base = p.root("repo");
    git(&base, &["init", "-q", "-b", "main"]);
    git(&base, &["add", "."]);
    git(&base, &["commit", "-q", "-m", "x"]);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["lint", "."])
        .current_dir(&base)
        .env("XDG_CACHE_HOME", p.root("cache"))
        .env("GIT_DIR", base.join(".git"))
        .env("GIT_INDEX_FILE", base.join(".git/index"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    git(&base, &["diff", "--exit-code", "HEAD"]);
    git(&base, &["symbolic-ref", "HEAD"]);
    assert!(!base.join(".git/shallow").exists());
}

#[test]
fn a_missing_git_is_named() {
    let (p, address) = with_repository();
    p.run(&["module", "add", &address, "--tag", "v1"]).ok();
    std::fs::remove_dir_all(p.root("cache")).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["apply", "."])
        .current_dir(p.root("repo"))
        .env("XDG_CACHE_HOME", p.root("cache"))
        .env("PATH", p.root("out"))
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("needs git; install it first"), "{error}");
}

#[test]
fn validate_checks_examples_and_pages() {
    let p = project("");
    p.run(&["lint"]).ok();
    p.run(&["module", "build", "web"]).ok();
    p.run(&["lint"]).ok();
    let code = p.read("modules/web/Site.cvl");
    let example = "--- ```lua\n--- caravel.web.Site{ nme = \"a\" }\n--- ```\nexport type Params";
    p.write(
        "modules/web/Site.cvl",
        &code.replacen("export type Params", example, 1),
    );
    let stale = "the documentation of web is out of date: run `caravel module build web`";
    p.run(&["lint"]).fails_with(stale);
    p.run(&["module", "build", "web"]).ok();
    p.run(&["lint"]).fails_with("the example of web.Site:1");
}
