//! Shape of the CI configuration: the job stays inside its own slot, reuses its downloads, never
//! multiplies a hang by retrying it, runs on the promotion branches, and keeps its shell logic in
//! ci/ scripts rather than in the YAML.

mod common;

use common::*;
use std::process::Command;

fn ci() -> String {
    read(&root().join(".gitlab-ci.yml"))
}

fn go_setup() -> String {
    let path = root().join("ci/go-setup.sh");
    assert!(
        path.is_file(),
        "ci/go-setup.sh (the Go toolchain setup) is missing"
    );
    read(&path)
}

/// The lines of the top-level block `name:` (its indented body).
fn block(ci: &str, name: &str) -> Vec<String> {
    ci.lines()
        .skip_while(|line| *line != format!("{name}:"))
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with(' '))
        .map(str::to_owned)
        .collect()
}

#[test]
fn ci_comments_describe_the_native_host() {
    // The job runs on the native Mac host class, not in an arm pod with a pod memory request.
    let ci = ci();
    assert!(
        !ci.contains("arm pod"),
        "stale comment: the job does not run in an arm pod"
    );
    assert!(
        !ci.contains("4Gi"),
        "stale comment: there is no pod memory request"
    );
}

#[test]
fn ci_touches_only_its_own_slot() {
    // Another slot's go-path belongs to whatever job runs there now.
    let ci = ci();
    let setup = go_setup();
    for text in [&ci, &setup] {
        assert!(
            !text.contains("w*/go-path"),
            "CI must not chmod other slots' go-path"
        );
        assert!(
            !text.contains("dirname \"$CI_BUILDS_DIR\""),
            "CI must stay inside its own slot ($CI_BUILDS_DIR)"
        );
    }
}

#[test]
fn ci_caches_the_go_downloads() {
    let ci = ci();
    let cache = block(&ci, "ci").join("\n");
    assert!(
        cache.lines().any(|line| line == "  cache:"),
        "the ci job has no cache"
    );
    assert!(cache.contains("provider/go.sum") && cache.contains("sdk/go.sum"));
    assert!(
        cache.contains(".go/dl"),
        "the Go toolchain tarball is not cached"
    );
    assert!(
        cache.contains(".go/mod/cache/download"),
        "the Go module downloads are not cached"
    );
    let setup = go_setup();
    assert!(setup.contains("GOMODCACHE=\"$CI_PROJECT_DIR/.go/mod\""));
    let ignore = read(&root().join(".gitignore"));
    assert!(
        ignore.lines().any(|line| line == "/.go/"),
        "the cache dir must stay untracked"
    );
}

#[test]
fn ci_never_retries_a_timeout() {
    // Each go test stage may run 20 minutes: a retried hang would burn the timeout three times.
    let ci = ci();
    let retries: Vec<String> = block(&ci, "default")
        .into_iter()
        .filter(|line| line.trim_start().starts_with("retry:"))
        .collect();
    assert_eq!(
        retries.len(),
        1,
        "expected one default retry line: {retries:?}"
    );
    let retry = retries[0].split('#').next().unwrap().trim();
    assert_eq!(
        retry,
        "retry: { max: 2, when: [runner_system_failure, scheduler_failure] }"
    );
    assert!(
        !block(&ci, "ci")
            .iter()
            .any(|line| line.trim_start().starts_with("retry:")),
        "the ci job must not override default retry"
    );
}

#[test]
fn ci_runs_on_the_promotion_branches() {
    let ci = ci();
    let rules = block(&ci, "workflow").join("\n");
    for branch in ["\"qa\"", "\"main\""] {
        assert!(rules.contains(branch), "no pipeline for pushes to {branch}");
    }
    assert!(rules.contains(
        r#"$CI_PIPELINE_SOURCE == "push" && $CI_COMMIT_BRANCH =~ /^(dev|qa|main|train\/.+)$/"#
    ));
    assert!(rules.contains("$CI_COMMIT_TAG"), "no pipeline for tags");
}

#[test]
fn mirror_runs_only_after_ci_passes() {
    // A public mirror or release must never start beside, or survive, a failing ci job.
    let ci = ci();
    let mirror = block(&ci, "mirror");
    let needs: Vec<&str> = mirror
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("  needs:"))
        .collect();
    assert_eq!(needs, ["  needs: [{job: ci, artifacts: false}]"]);
    for name in ["ci", "mirror"] {
        assert!(
            !block(&ci, name).join("\n").contains("allow_failure"),
            "the {name} job must not allow failure"
        );
    }
    assert!(
        !mirror.join("\n").contains("when: always"),
        "the mirror job must not run after a failed ci job"
    );
}

#[test]
fn ci_logic_lives_in_scripts() {
    let ci = ci();
    assert!(
        !ci.contains("case \" $GOFLAGS \""),
        "the GOFLAGS guard belongs in ci/go-setup.sh"
    );
    assert!(
        !ci.contains("infra 223324"),
        "the infra notes belong in ci/go-setup.sh"
    );
    assert!(ci.contains("- . ci/go-setup.sh"));
    let setup = go_setup();
    assert!(setup.contains("-modcacherw"));
    assert!(setup.contains("shasum -a 256"));
}

#[test]
fn ci_never_auto_installs_a_rust_toolchain() {
    // The native host's preinstalled toolchain only: a missing one fails instead of downloading.
    let ci = ci();
    assert!(ci.contains("RUSTUP_AUTO_INSTALL: \"0\""));
}

#[test]
fn ci_runs_only_when_expected() {
    // Only stable v0/v1 release tags and pushes to the supported branches.
    // archive/* tags, other tags and feature-branch pushes get no pipeline.
    let rules = block(&ci(), "workflow").join("\n");
    let pattern = rules
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("- if: '$CI_COMMIT_TAG && $CI_COMMIT_TAG !~ /")?
                .strip_suffix("/'")
        })
        .expect("missing release tag guard");
    assert!(rules.contains(&format!("{pattern}/'\n      when: never")));
    // 0.0.0 is the Go SDK's unstamped sentinel; release validation refuses it too.
    assert!(rules.contains("- if: '$CI_COMMIT_TAG == \"v0.0.0\"'"));
    assert!(rules.contains(
        "\"v0.0.0\"' # the Go SDK's unstamped version sentinel is not releasable\n      when: never"
    ));
    // Components stop at npm's Number.MAX_SAFE_INTEGER, as validate_version does.
    for (tag, accepted) in [
        ("v0.0.1", true),
        ("v1.0.10", true),
        ("v1.999999999999999.1", true),
        ("v1.8999999999999999.0", true),
        ("v1.9006999999999999.0", true),
        ("v1.9007199254740991.0", true),
        ("v0.0.9007199254740991", true),
        ("v1.9007199254740992.0", false),
        ("v1.0.9007199254740992", false),
        ("v1.9007199254741000.0", false),
        ("v1.9999999999999999.1", false),
        ("v1.9999999999999999999.1", false),
        ("v1.18446744073709551615.0", false),
        ("v0.0.18446744073709551615", false),
        ("v1.18446744073709551616.0", false),
        ("v1.0.18446744073709551616", false),
        ("v1.99999999999999999999.1", false),
        ("v1.1.99999999999999999999", false),
        ("v2.0.0", false),
        ("v1-checkpoint", false),
        ("v1.01.0", false),
        ("v1.0.01", false),
        ("v1x0x0", false),
        ("v1.0.0-rc", false),
        ("archive/v1.0.0", false),
    ] {
        let status = Command::new("awk")
            .arg("BEGIN { exit (ENVIRON[\"TAG\"] ~ ENVIRON[\"PATTERN\"] ? 0 : 1) }")
            .env("LC_ALL", "C")
            .env("TAG", tag)
            .env("PATTERN", pattern)
            .status()
            .expect("evaluate workflow tag pattern with awk");
        assert_eq!(status.code(), Some(i32::from(!accepted)), "tag {tag}");
    }
    assert!(
        rules.contains(
            r#"- if: '$CI_PIPELINE_SOURCE == "push" && $CI_COMMIT_BRANCH && $CI_COMMIT_BRANCH !~ /^(dev|qa|main|train\/.+)$/'
      when: never"#
        ),
        "no never-guard for pushes to branches other than dev, qa, main and train/*"
    );
}

#[test]
fn ci_checks_generation_drift_with_the_pinned_pulumi_cli() {
    let pin = sdk_tool::check_pulumi::required_version(&root().join("provider/go.mod")).unwrap();
    let setup = go_setup();
    assert!(
        setup.contains(&format!("pulumi_version={pin}\n")),
        "CI Pulumi CLI is not {pin}"
    );
    assert!(setup.contains("echo \"$pulumi_sha256  $pulumi_tgz\" | shasum -a 256 -c -"));
    let run = read(&root().join("ci/run.sh"));
    assert!(
        run.trim_end().ends_with("make drift"),
        "ci/run.sh must end with make drift"
    );
}
