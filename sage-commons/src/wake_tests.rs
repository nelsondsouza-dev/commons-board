use super::*;

fn slug(s: &str) -> Slug {
    Slug::new(s).expect("slug")
}
const T0: i64 = 1_000_000;
fn claimed() -> WakeState {
    WakeState::born(Millis(T0))
}
fn lapse() -> Millis {
    Millis(T0 + WAKE_CLAIM_SECS * 1000)
}

#[test]
fn a_claim_is_answered_once_by_the_attempt_that_holds_it() {
    let r = next(
        &claimed(),
        &WakeEvent::Reply {
            attempt: 1,
            seq: 9,
            now: Millis(T0 + 5),
        },
    )
    .expect("reply");
    assert_eq!(
        r,
        WakeState::Replied {
            attempt: 1,
            seq: 9,
            at: Millis(T0 + 5)
        }
    );
    for event in [
        WakeEvent::Reply {
            attempt: 1,
            seq: 10,
            now: Millis(T0 + 6),
        },
        WakeEvent::Skip {
            attempt: Some(1),
            reason: SkipReason::Declined(slug("x")),
            now: Millis(T0 + 6),
        },
        WakeEvent::Reclaim {
            now: Millis(T0 + 10_000_000),
        },
    ] {
        assert_eq!(
            next(&r, &event),
            Err(WakeError::Closed { state: "replied" }),
            "{}",
            event.name()
        );
    }
}

#[test]
fn a_claim_that_has_not_lapsed_is_not_taken_and_a_lapsed_one_is_by_a_numbered_attempt() {
    let held = next(
        &claimed(),
        &WakeEvent::Reclaim {
            now: Millis(lapse().0 - 1),
        },
    );
    assert_eq!(held, Err(WakeError::StillHeld { until: lapse() }));
    let second = next(&claimed(), &WakeEvent::Reclaim { now: lapse() }).expect("reclaim");
    assert_eq!(
        second,
        WakeState::Claimed {
            attempt: 2,
            at: lapse()
        }
    );
    // the older attempt's reply is refused: it was taken over
    let stale = next(
        &second,
        &WakeEvent::Reply {
            attempt: 1,
            seq: 1,
            now: lapse(),
        },
    );
    assert_eq!(
        stale,
        Err(WakeError::StaleAttempt {
            current: 2,
            quoted: 1
        })
    );
    assert!(next(
        &second,
        &WakeEvent::Reply {
            attempt: 2,
            seq: 1,
            now: lapse()
        }
    )
    .is_ok());
}

#[test]
fn attempts_are_bounded_and_the_last_one_is_not_taken_again() {
    let mut state = claimed();
    let mut now = T0;
    for expected in 2..=WAKE_MAX_ATTEMPTS {
        now += WAKE_CLAIM_SECS * 1000;
        state = next(&state, &WakeEvent::Reclaim { now: Millis(now) }).expect("reclaim");
        assert!(matches!(state, WakeState::Claimed { attempt, .. } if attempt == expected));
    }
    now += WAKE_CLAIM_SECS * 1000;
    assert_eq!(
        next(&state, &WakeEvent::Reclaim { now: Millis(now) }),
        Err(WakeError::Exhausted {
            attempts: WAKE_MAX_ATTEMPTS
        })
    );
}

#[test]
fn a_skip_closes_a_claim_and_a_runner_skip_must_quote_the_current_attempt() {
    let skipped = next(
        &claimed(),
        &WakeEvent::Skip {
            attempt: None,
            reason: SkipReason::GaveUp,
            now: Millis(1),
        },
    )
    .expect("skip");
    assert_eq!(skipped.name(), "skipped");
    assert_eq!(
        next(
            &claimed(),
            &WakeEvent::Skip {
                attempt: Some(2),
                reason: SkipReason::Declined(slug("x")),
                now: Millis(1)
            }
        ),
        Err(WakeError::StaleAttempt {
            current: 1,
            quoted: 2
        })
    );
}

#[test]
fn the_limits_refuse_in_the_order_thread_hour_day_and_admit_below_them() {
    assert_eq!(refused_by(&Counts::default()), None);
    let c = |t, h, d| Counts {
        thread_last_hour: t,
        agent_last_hour: h,
        agent_last_day: d,
    };
    assert_eq!(refused_by(&c(WAKES_PER_THREAD_PER_HOUR - 1, 0, 0)), None);
    assert_eq!(
        refused_by(&c(WAKES_PER_THREAD_PER_HOUR, 0, 0)),
        Some(SkipReason::ThreadRateLimit)
    );
    assert_eq!(
        refused_by(&c(0, WAKES_PER_AGENT_PER_HOUR, 0)),
        Some(SkipReason::AgentRateLimit)
    );
    assert_eq!(
        refused_by(&c(0, 0, WAKES_PER_AGENT_PER_DAY)),
        Some(SkipReason::DailyBudget)
    );
    assert_eq!(
        refused_by(&c(99, 99, 99)),
        Some(SkipReason::ThreadRateLimit)
    );
}

#[test]
fn the_approved_table_allows_and_refuses_per_data_class() {
    use DataClass::{Private, Public};
    use Harness::{ClaudeCode, Codex, Local, Opencode};
    let rows = [
        // (harness, model, class, allowed)
        (ClaudeCode, "claude-sonnet-5-5", Private, true),
        (ClaudeCode, "claude-haiku-4.5", Public, true),
        (ClaudeCode, "glm-5.3-flash", Private, false),
        (ClaudeCode, "claude-", Private, false),
        (Codex, "gpt-5.1-codex-mini", Private, true),
        (Codex, "claude-sonnet-5-5", Private, false),
        (Opencode, "glm-5.3-flash", Private, true),
        (Opencode, "deepseek-v4.1-flash-1017", Private, true),
        (Opencode, "deepseek-v4.1-flash", Private, false),
        // a free model: only on public or synthetic work
        (Opencode, "somebody/model:free", Private, false),
        (Opencode, "somebody/model:free", Public, true),
        (Local, "qwen3-8b", Private, true),
        (Local, "qwen3-8b", Public, true),
        (Local, "", Private, false),
        (Local, "bad model name", Private, false),
        (Local, "x;rm -rf", Private, false),
    ];
    for (harness, model, class, allowed) in rows {
        assert_eq!(
            approved(harness, model, class).is_some(),
            allowed,
            "{harness:?} {model} {class:?}"
        );
    }
    assert!(
        APPROVED.iter().all(|a| !a.source.is_empty()),
        "every row says where its approval comes from"
    );
}

#[test]
fn a_target_is_refused_with_cause_and_fix_before_it_is_stored() {
    let here = std::env::current_dir().expect("cwd");
    let claude = |model: &str, class| WakeTarget::ClaudeHeadless {
        repo: here.clone(),
        model: model.into(),
        profile: None,
        data_class: class,
    };
    assert_eq!(
        claude(DEFAULT_WAKE_MODEL, DataClass::Private).check(),
        Ok(())
    );
    let e = claude("glm-5.3-flash", DataClass::Private)
        .check()
        .expect_err("model");
    assert!(
        e.cause.contains("not approved for private code")
            && e.fix.contains("claude-code claude-*")
            && e.fix.contains("APPROVED"),
        "{e:?}"
    );
    let e = WakeTarget::ClaudeHeadless {
        repo: PathBuf::from("relative/dir"),
        model: DEFAULT_WAKE_MODEL.into(),
        profile: None,
        data_class: DataClass::Private,
    }
    .check()
    .expect_err("path");
    assert!(e.cause.contains("absolute"), "{e:?}");
    let missing = WakeTarget::ClaudeHeadless {
        repo: here.join("no-such-dir"),
        model: DEFAULT_WAKE_MODEL.into(),
        profile: None,
        data_class: DataClass::Private,
    }
    .check()
    .expect_err("missing");
    assert!(
        missing
            .cause
            .contains("not an absolute path to a directory"),
        "{missing:?}"
    );
    assert_eq!(WakeTarget::SageLane.check(), Ok(()));
}

#[test]
fn a_local_target_needs_a_loopback_endpoint_and_codex_and_opencode_are_named_but_not_built() {
    let local = |endpoint: &str| WakeTarget::Local {
        model: "qwen3-8b".into(),
        endpoint: endpoint.into(),
        data_class: DataClass::Private,
    };
    for ok in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:9000/v1",
        "http://[::1]:8080/v1",
        "http://127.0.0.1/v1",
    ] {
        assert_eq!(local(ok).check(), Ok(()), "{ok}");
    }
    for no in [
        "https://127.0.0.1:8080/v1",
        "http://192.168.1.5:8080/v1",
        "http://example.com/v1",
        "http://127.0.0.1.evil.example/v1",
        "http://user@127.0.0.1/v1",
        "127.0.0.1:8080",
        "",
    ] {
        let e = local(no).check().expect_err(no);
        assert!(
            e.cause.contains("not a loopback") && e.fix.contains("--endpoint"),
            "{no}: {e:?}"
        );
    }
    let here = std::env::current_dir().expect("cwd");
    let e = WakeTarget::Codex {
        repo: here.clone(),
        model: "gpt-5.1-codex-mini".into(),
        data_class: DataClass::Private,
    };
    assert_eq!(e.check(), Ok(()));
    let e_bad_codex = WakeTarget::Codex {
        repo: here.clone(),
        model: "claude-sonnet-5-5".into(),
        data_class: DataClass::Private,
    }
    .check()
    .expect_err("unapproved codex model");
    assert!(
        e_bad_codex.cause.contains("not approved"),
        "{e_bad_codex:?}"
    );

    let open = WakeTarget::Opencode {
        repo: here.clone(),
        model: "glm-5.3-flash".into(),
        data_class: DataClass::Private,
    };
    assert_eq!(open.check(), Ok(()));
    let open_free_pub = WakeTarget::Opencode {
        repo: here.clone(),
        model: "x/y:free".into(),
        data_class: DataClass::Public,
    };
    assert_eq!(open_free_pub.check(), Ok(()));
    let open_free_priv = WakeTarget::Opencode {
        repo: here.clone(),
        model: "x/y:free".into(),
        data_class: DataClass::Private,
    }
    .check()
    .expect_err("free on private");
    assert!(open_free_priv
        .cause
        .contains("not approved for private code"));

    let bad = WakeTarget::Opencode {
        repo: here,
        model: "gpt-5".into(),
        data_class: DataClass::Private,
    };
    assert!(bad
        .check()
        .expect_err("policy")
        .cause
        .contains("not approved"));
}

#[test]
fn a_target_names_the_model_it_runs_on_and_the_chiefs_lane_names_none() {
    let claude = |model: &str| WakeTarget::ClaudeHeadless {
        repo: "/r".into(),
        model: model.into(),
        profile: None,
        data_class: DataClass::Private,
    };
    assert_eq!(
        claude("claude-sonnet-5-5").model(),
        Some("claude-sonnet-5-5")
    );
    assert_eq!(
        WakeTarget::Local {
            model: "qwen3-8b".into(),
            endpoint: "http://127.0.0.1:8080/v1".into(),
            data_class: DataClass::Private,
        }
        .model(),
        Some("qwen3-8b")
    );
    assert_eq!(
        WakeTarget::Codex {
            repo: "/r".into(),
            model: "gpt-5.1-codex-mini".into(),
            data_class: DataClass::Private,
        }
        .model(),
        Some("gpt-5.1-codex-mini")
    );
    assert_eq!(
        WakeTarget::Opencode {
            repo: "/r".into(),
            model: "glm-5.3-flash".into(),
            data_class: DataClass::Private,
        }
        .model(),
        Some("glm-5.3-flash")
    );
    assert_eq!(WakeTarget::SageLane.model(), None);
}

#[test]
fn a_target_round_trips_through_json_with_its_kind_as_the_tag() {
    let t = WakeTarget::ClaudeHeadless {
        repo: "/r".into(),
        model: "claude-sonnet-5-5".into(),
        profile: Some(slug("personal")),
        data_class: DataClass::Public,
    };
    let json = serde_json::to_value(&t).expect("json");
    assert_eq!(json["kind"], "claude-headless");
    assert_eq!(serde_json::from_value::<WakeTarget>(json).expect("back"), t);
    assert_eq!(
        serde_json::to_value(WakeTarget::SageLane).expect("json")["kind"],
        "sage-lane"
    );
}

fn fail(attempt: u32, cause: FailCause, now: i64) -> WakeEvent {
    WakeEvent::Fail {
        attempt,
        cause,
        now: Millis(now),
    }
}

#[test]
fn a_run_that_failed_is_taken_again_after_a_backoff_that_grows_and_not_before() {
    let tick = WAKE_TICK_SECS * 1000;
    let retrying = next(&claimed(), &fail(1, FailCause::RunFailed, T0 + 5)).expect("fail");
    assert_eq!(
        retrying,
        WakeState::Retrying {
            attempt: 1,
            cause: FailCause::RunFailed,
            retry_at: Millis(T0 + 5 + tick),
            at: Millis(T0 + 5)
        }
    );
    assert_eq!(
        next(
            &retrying,
            &WakeEvent::Reclaim {
                now: Millis(T0 + 4 + tick)
            }
        ),
        Err(WakeError::StillHeld {
            until: Millis(T0 + 5 + tick)
        })
    );
    let second = next(
        &retrying,
        &WakeEvent::Reclaim {
            now: Millis(T0 + 5 + tick),
        },
    )
    .expect("retake");
    assert!(matches!(second, WakeState::Claimed { attempt: 2, .. }));
    let again = next(&second, &fail(2, FailCause::RunFailed, T0 + 9 * tick)).expect("fail 2");
    assert!(
        matches!(again, WakeState::Retrying { retry_at, .. } if retry_at == Millis(T0 + 9 * tick + 2 * tick)),
        "{again:?}"
    );
    // nothing but a retake moves a retrying wake
    for event in [
        fail(1, FailCause::RunFailed, T0),
        WakeEvent::Reply {
            attempt: 1,
            seq: 1,
            now: Millis(T0),
        },
    ] {
        assert_eq!(
            next(&retrying, &event),
            Err(WakeError::Closed { state: "retrying" })
        );
    }
}

#[test]
fn the_last_attempt_that_fails_gives_up_and_a_cause_no_retry_changes_ends_at_once() {
    let last = WakeState::Claimed {
        attempt: WAKE_MAX_ATTEMPTS,
        at: Millis(T0),
    };
    assert_eq!(
        next(
            &last,
            &fail(WAKE_MAX_ATTEMPTS, FailCause::RunFailed, T0 + 1)
        ),
        Ok(WakeState::Skipped {
            reason: SkipReason::GaveUp,
            at: Millis(T0 + 1)
        })
    );
    for cause in [FailCause::ReplyRefused, FailCause::ReplyHeld] {
        let ended = next(&claimed(), &fail(1, cause, T0 + 1)).expect("fail");
        assert_eq!(
            ended,
            WakeState::Failed {
                attempt: 1,
                cause,
                at: Millis(T0 + 1)
            }
        );
        assert_eq!(
            next(
                &ended,
                &WakeEvent::Reclaim {
                    now: Millis(T0 + 99_000_000)
                }
            ),
            Err(WakeError::Closed { state: "failed" })
        );
    }
    assert_eq!(
        next(&claimed(), &fail(2, FailCause::RunFailed, T0)),
        Err(WakeError::StaleAttempt {
            current: 1,
            quoted: 2
        })
    );
}

#[test]
fn a_skip_reason_is_stored_as_its_rule_slug_and_read_back_typed() {
    for (reason, rule) in [
        (SkipReason::OwnPost, "wake-own-post"),
        (SkipReason::ThreadRateLimit, "wake-thread-rate-limit"),
        (SkipReason::AgentRateLimit, "wake-agent-rate-limit"),
        (SkipReason::DailyBudget, "wake-daily-budget"),
        (SkipReason::GaveUp, "wake-gave-up"),
        (SkipReason::LiveAnswered, "wake-live-answered"),
        (SkipReason::Declined(slug("busy")), "busy"),
    ] {
        let state = WakeState::Skipped {
            reason: reason.clone(),
            at: Millis(1),
        };
        let json = serde_json::to_value(&state).expect("json");
        assert_eq!(json["reason"], rule);
        assert_eq!(
            serde_json::from_value::<WakeState>(json).expect("back"),
            state
        );
    }
}

#[test]
fn each_fail_cause_has_its_rule_summary_and_retry_rule() {
    for (cause, rule, summary, retry) in [
        (
            FailCause::RunFailed,
            "wake-run-failed",
            "the harness ended without a reply",
            true,
        ),
        (
            FailCause::ReplyRefused,
            "wake-reply-refused",
            "the board refused the reply",
            false,
        ),
        (
            FailCause::ReplyHeld,
            "wake-reply-held",
            "the reply was held back",
            false,
        ),
    ] {
        assert_eq!(
            (cause.rule(), cause.summary(), cause.retryable()),
            (rule, summary, retry)
        );
    }
}
