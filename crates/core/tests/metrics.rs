use std::collections::HashMap;

use jihwi_core::metrics::{
    HostMetrics, ProcMetrics, ProcessEntry, ResourcePressure, aggregate_sessions,
    collect_processes, diagnose_prompt, effective_session_limit, format_bytes, format_cpu,
    format_duration, format_memory_pair, format_since, format_start_time_in,
};

#[test]
fn aggregates_descendants_without_double_counting_child_sessions() {
    let procs = [
        (10, None, 10.0, 100, 1000, 600),
        (11, Some(10), 5.5, 50, 1100, 500),
        (12, Some(11), 2.5, 25, 1200, 400),
        // 별도 세션으로 추적 중인 자식 프로세스와 그 하위 프로세스
        (20, Some(10), 30.0, 300, 1300, 300),
        (21, Some(20), 4.0, 40, 1400, 200),
    ];
    let sessions = HashMap::from([(10, "parent".to_owned()), (20, "child".to_owned())]);

    let result = aggregate_sessions(&procs, &sessions);
    assert_eq!(
        result.get("parent"),
        Some(&ProcMetrics {
            cpu_percent: 18.0,
            memory_bytes: 175,
            process_count: 3,
            start_time: 1000,
            run_time: 600,
        })
    );
    assert_eq!(
        result.get("child"),
        Some(&ProcMetrics {
            cpu_percent: 34.0,
            memory_bytes: 340,
            process_count: 2,
            start_time: 1300,
            run_time: 300,
        })
    );
}

#[test]
fn handles_missing_pids_cycles_and_multiple_pids_for_same_session() {
    let procs = [
        (1, Some(2), 1.0, 10, 500, 100),
        (2, Some(1), 2.0, 20, 400, 200),
        (3, None, 3.0, 30, 300, 300),
    ];
    let sessions = HashMap::from([
        (1, "same".to_owned()),
        (3, "same".to_owned()),
        (99, "missing".to_owned()),
    ]);

    let result = aggregate_sessions(&procs, &sessions);
    assert_eq!(
        result.get("same"),
        Some(&ProcMetrics {
            cpu_percent: 6.0,
            memory_bytes: 60,
            process_count: 3,
            start_time: 300,
            run_time: 300,
        })
    );
    assert!(!result.contains_key("missing"));
}

#[test]
fn formats_cpu_and_memory_values() {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    assert_eq!(format_cpu(-1.5), "0%");
    assert_eq!(format_cpu(12.4), "12%");
    assert_eq!(format_cpu(145.6), "146%");

    assert_eq!(format_bytes(0), "0MB");
    assert_eq!(format_bytes(320 * MIB), "320MB");
    assert_eq!(format_bytes((1.4 * GIB as f64) as u64), "1.4GB");

    assert_eq!(format_memory_pair(0, 0), "0MB");
    assert_eq!(
        format_memory_pair((18.4 * GIB as f64) as u64, 32 * GIB),
        "18.4/32GB"
    );
    assert_eq!(format_memory_pair(256 * MIB, 512 * MIB), "256/512MB");
}

#[test]
fn formats_bytes_as_gb_when_rounded_mb_reaches_1024() {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    let cutoff = GIB - MIB / 2;

    assert_eq!(format_bytes(cutoff - 1), "1023MB");
    assert_eq!(format_bytes(cutoff), "1.0GB");
      assert_eq!(format_bytes(GIB - 1), "1.0GB");
}

#[test]
fn computes_memory_percent_and_high_thresholds() {
    const GIB: u64 = 1024 * 1024 * 1024;

    let empty = HostMetrics::default();
    assert_eq!(empty.memory_percent(), 0);
    assert!(!empty.high());

    let normal = HostMetrics {
        cpu_percent: 42.0,
        used_memory: 16 * GIB,
        total_memory: 32 * GIB,
        process_count: 400,
    };
    assert_eq!(normal.memory_percent(), 50);
    assert!(!normal.high());

    let high_cpu = HostMetrics {
        cpu_percent: 85.0,
        ..normal
    };
    assert!(high_cpu.high());

    let high_mem = HostMetrics {
        used_memory: 28 * GIB,
        ..normal
    };
    assert_eq!(high_mem.memory_percent(), 88);
    assert!(high_mem.high());

    assert!(
        ProcMetrics {
            cpu_percent: 100.0,
            memory_bytes: 100 * 1024 * 1024,
            process_count: 1,
            start_time: 0,
            run_time: 0,
        }
        .high()
    );
    assert!(
        ProcMetrics {
            cpu_percent: 5.0,
            memory_bytes: 2 * GIB,
            process_count: 1,
            start_time: 0,
            run_time: 0,
        }
        .high()
    );
    assert!(
        !ProcMetrics {
            cpu_percent: 50.0,
            memory_bytes: 512 * 1024 * 1024,
            process_count: 2,
            start_time: 0,
            run_time: 0,
        }
        .high()
    );
}

#[test]
fn collects_processes_sorted_and_attributed_to_nearest_session() {
    let procs = [
        (10, None, "claude".into(), 12.0, 200, 100, 90),
        (11, Some(10), "cargo".into(), 80.0, 400, 110, 80),
        (20, Some(10), "codex".into(), 12.0, 500, 120, 70),
        (21, Some(20), "node".into(), 5.0, 100, 130, 60),
        (30, None, "WindowServer".into(), 30.0, 600, 10, 180),
    ];
    let sessions = HashMap::from([(10, "parent".to_owned()), (20, "child".to_owned())]);

    let entries = collect_processes(&procs, &sessions);
    assert_eq!(
        entries,
        vec![
            ProcessEntry {
                pid: 11,
                name: "cargo".into(),
                cpu_percent: 80.0,
                memory_bytes: 400,
                start_time: 110,
                run_time: 80,
                session: Some("parent".into()),
            },
            ProcessEntry {
                pid: 30,
                name: "WindowServer".into(),
                cpu_percent: 30.0,
                memory_bytes: 600,
                start_time: 10,
                run_time: 180,
                session: None,
            },
            ProcessEntry {
                pid: 20,
                name: "codex".into(),
                cpu_percent: 12.0,
                memory_bytes: 500,
                start_time: 120,
                run_time: 70,
                session: Some("child".into()),
            },
            ProcessEntry {
                pid: 10,
                name: "claude".into(),
                cpu_percent: 12.0,
                memory_bytes: 200,
                start_time: 100,
                run_time: 90,
                session: Some("parent".into()),
            },
            ProcessEntry {
                pid: 21,
                name: "node".into(),
                cpu_percent: 5.0,
                memory_bytes: 100,
                start_time: 130,
                run_time: 60,
                session: Some("child".into()),
            },
        ]
    );
}

#[test]
fn formats_durations_and_start_times() {
    assert_eq!(format_duration(42), "42초");
    assert_eq!(format_duration(125), "2분");
    assert_eq!(format_duration(3600), "1시간");
    assert_eq!(format_duration(5400), "1시간 30분");
    assert_eq!(format_duration(86_400), "1일");
    assert_eq!(format_duration(90_000), "1일 1시간");

    let utc = jiff::tz::TimeZone::UTC;
    // 2026-12-29T14:30:00Z = 1798554600
    let now = 1_798_554_600_i64;
    assert_eq!(format_start_time_in(0, now, &utc), "");
    assert_eq!(
        format_start_time_in((now - 1800) as u64, now, &utc),
        "14:00"
    );
    assert_eq!(
        format_start_time_in((now - 86_400) as u64, now, &utc),
        "12-28 14:30"
    );
    assert_eq!(format_since(0, 120), "2분째");
}

#[test]
fn computes_resource_pressure_and_effective_session_limit() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let normal = HostMetrics {
        cpu_percent: 30.0,
        used_memory: 10 * GIB,
        total_memory: 32 * GIB,
        process_count: 300,
    };
    let elevated_mem = HostMetrics {
        used_memory: 23 * GIB,
        ..normal
    };
    let high_cpu = HostMetrics {
        cpu_percent: 88.0,
        ..normal
    };
    assert_eq!(HostMetrics::default().pressure(), ResourcePressure::Normal);
    assert_eq!(normal.pressure(), ResourcePressure::Normal);
    assert_eq!(elevated_mem.pressure(), ResourcePressure::Elevated);
    assert_eq!(high_cpu.pressure(), ResourcePressure::High);

    assert_eq!(effective_session_limit(6, ResourcePressure::Normal), 6);
    assert_eq!(effective_session_limit(6, ResourcePressure::Elevated), 3);
    assert_eq!(effective_session_limit(2, ResourcePressure::Elevated), 2);
    assert_eq!(effective_session_limit(1, ResourcePressure::Elevated), 1);
    assert_eq!(effective_session_limit(6, ResourcePressure::High), 1);
}

#[test]
fn diagnose_prompt_includes_host_processes_and_sessions() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let host = HostMetrics {
        cpu_percent: 96.0,
        used_memory: 21 * GIB,
        total_memory: 24 * GIB,
        process_count: 820,
    };
    let top_cpu = vec![ProcessEntry {
        pid: 123,
        name: "rustc".into(),
        cpu_percent: 240.0,
        memory_bytes: 2 * GIB,
        start_time: 100,
        run_time: 60,
        session: Some("codex:1".into()),
    }];
    let top_mem = top_cpu.clone();
    let sessions = vec![(
        "build-worker".into(),
        ProcMetrics {
            cpu_percent: 240.0,
            memory_bytes: 2 * GIB,
            process_count: 3,
            start_time: 100,
            run_time: 60,
        },
    )];

    let prompt = diagnose_prompt(host, &top_cpu, &top_mem, &sessions);
    assert!(prompt.contains("CPU 96%"));
    assert!(prompt.contains("21.0/24GB"));
    assert!(prompt.contains("rustc"));
    assert!(prompt.contains("build-worker"));
    assert!(prompt.contains("도구와 명령을 실행하지 말고"));
}
