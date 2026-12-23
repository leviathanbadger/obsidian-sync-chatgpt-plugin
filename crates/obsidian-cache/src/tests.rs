use super::*;

#[test]
fn unreachable_cache_never_runs_a_calculation() {
    let cache = ResultCache(Client::open("redis://127.0.0.1:0").unwrap());
    let key = CacheKey::new("Example", "expensive", "1", b"input");
    assert_eq!(
        cache.get_or_compute(&key, || panic!("unexpected paid call")),
        Err(CacheError::Unavailable)
    );
}

#[test]
#[ignore = "Run with python -B tests/redis_cache.py against its disposable Redis"]
fn redis_full_cache() {
    let port: u16 = std::env::var("TEST_REDIS_PORT").unwrap().parse().unwrap();
    let cache = ResultCache(Client::open(format!("redis://127.0.0.1:{port}")).unwrap());
    let key = CacheKey::new("Example", "model", "v1", b"synthetic image");
    let miss = CacheKey::new("Example", "model", "v3", b"new");
    assert_eq!(
        cache.spend_daily(&miss, 1, 10, Some(20)),
        Err(CacheError::Unavailable)
    );
    let never = || panic!("unexpected paid call");
    assert_eq!(
        cache.get_or_compute(&key, never).unwrap(),
        "synthetic caption"
    );
    assert_eq!(
        cache.get_or_compute(&miss, never),
        Err(CacheError::Unavailable)
    );
}

#[test]
#[ignore = "Run with python -B tests/redis_cache.py against its disposable Redis"]
fn redis_reservations_and_results() {
    let port: u16 = std::env::var("TEST_REDIS_PORT").unwrap().parse().unwrap();
    let cache = ResultCache(Client::open(format!("redis://127.0.0.1:{port}")).unwrap());
    assert!(cache.healthy());
    {
        use budget::{Call, Limits, Meter, Rates};
        let limits = Limits {
            images: 1,
            video_seconds: 25,
            estimated_micros: 110,
            ..Default::default()
        };
        let rates = Rates {
            image: 10,
            video_second: 4,
            ..Default::default()
        };
        let a = Meter::new(cache.clone(), "a", limits, limits, rates);
        let b = Meter::new(cache.clone(), "b", limits, limits, rates);
        let legacy = CacheKey::new("Example", "legacy", "v1", b"");
        assert_eq!(a.reserve(Call::Image), Ok(()));
        assert_eq!(b.reserve(Call::Image), Err("daily_limit"));
        assert!(matches!(
            b.reserve_video(26, &legacy, 1, 30),
            Ok(Some(DailyLimit::Units(_)))
        ));
        assert!(b.usage(false).unwrap().is_empty());
        assert_eq!(b.reserve_video(25, &legacy, 1, 30), Ok(None));
        assert_eq!(a.usage(true).unwrap()["estimated_micros"], 110);
        assert_eq!(b.usage(false).unwrap()["videos"], 1);
        assert!(matches!(
            cache.spend_daily(&legacy, 1, 1, None),
            Ok(Some(DailyLimit::Attempts(_)))
        ));
    }
    let budget = CacheKey::new("Example", "analysis-budget", "v1", b"");
    // One minute left after a 14-minute tutorial. A rejected video must
    // leave the remaining seconds and request slots usable by short clips.
    assert_eq!(cache.spend_daily(&budget, 3, 840, None), Ok(None));
    // Reopen the cache as a replacement reader would.
    drop(cache);
    let cache = ResultCache(Client::open(format!("redis://127.0.0.1:{port}")).unwrap());
    let reserve = |seconds| cache.spend_daily(&budget, 3, seconds, Some(900)).unwrap();
    assert!(matches!(reserve(61), Some(DailyLimit::Units(_))));
    assert_eq!(reserve(10), None);
    assert_eq!(reserve(50), None);
    assert!(matches!(
        cache.spend_daily(&budget, 4, 1, Some(900)),
        Ok(Some(DailyLimit::Units(_)))
    ));
    let Some(DailyLimit::Attempts(delay)) = cache.spend_daily(&budget, 3, 1, None).unwrap() else {
        panic!()
    };
    assert!((1..=86400).contains(&delay.as_secs()));
    for prefix in ["daily", "daily-units"] {
        let expiry: u64 = cmd("TTL")
            .arg(format!("{prefix}:{}", budget.0))
            .query(&mut cache.connect().unwrap())
            .unwrap();
        assert!(expiry.abs_diff(delay.as_secs()) <= 1);
    }
    assert_eq!(
        cache.spend_daily(
            &CacheKey::new("Other", "analysis-budget", "v1", b""),
            3,
            900,
            Some(900)
        ),
        Ok(None)
    );
    let stats = cache.stats().unwrap();
    assert!(stats.memory > 0 && stats.clients > 0);
    let key = CacheKey::new("Example", "model", "v1", b"synthetic image");
    let never = || panic!("unexpected paid call");
    let result = cache.get_or_compute(&key, || {
        assert_eq!(cache.get_or_compute(&key, never), Err(CacheError::Busy));
        Some("synthetic caption".to_string())
    });
    assert_eq!(result.unwrap(), "synthetic caption");
    assert_eq!(
        cache.get_or_compute(&key, never).unwrap(),
        "synthetic caption"
    );
    let mut conn = cache.connect().unwrap();
    assert_eq!(cmd("TTL").arg(&key.0).query::<i64>(&mut conn).unwrap(), -1);

    let expiring = CacheKey::new("Example", "youtube", "v1", b"test");
    let ttl = std::num::NonZeroU64::new(60);
    cache
        .get_or_compute_with_ttl(&expiring, ttl, || Some("metadata".into()))
        .unwrap();
    assert_eq!(
        cache
            .get_or_compute_with_ttl(&expiring, std::num::NonZeroU64::new(3600), never)
            .unwrap(),
        "metadata"
    );
    let remaining = cmd("TTL").arg(&expiring.0).query::<i64>(&mut conn).unwrap();
    assert!((1..=60).contains(&remaining));

    // Each member of a batch has an independent lease, including failures.
    let a = CacheKey::new("Example", "batch", "v1", b"a");
    let b = CacheKey::new("Example", "batch", "v1", b"b");
    assert_eq!(cache.get(&a).unwrap(), None);
    let Entry::Reserved(first) = cache.reserve(&a).unwrap() else {
        panic!()
    };
    let Entry::Reserved(second) = cache.reserve(&b).unwrap() else {
        panic!()
    };
    assert!(matches!(cache.reserve(&a), Err(CacheError::Busy)));
    second.finish(Some("metadata".into()), ttl).unwrap();
    assert_eq!(first.finish(None, ttl), Err(CacheError::Invalid));
    assert!(cache.get(&a).unwrap().is_none());
    assert!(matches!(cache.reserve(&b).unwrap(), Entry::Cached(s) if s == "metadata"));
    assert_eq!(cache.get(&b).unwrap().as_deref(), Some("metadata"));

    let other = CacheKey::new("Example", "model", "v2", b"synthetic image");
    for value in [None, Some(" ".into()), Some("x".repeat(MAX_BYTES + 1))] {
        assert_eq!(
            cache.get_or_compute(&other, || value),
            Err(CacheError::Invalid)
        );
    }
    let late = cache.get_or_compute(&other, || {
        let ttl = cmd("TTL").arg(&other.0).query::<u64>(&mut conn).unwrap();
        assert!((1..=LEASE_SECONDS).contains(&ttl));
        // Simulate expiry and completion by another worker.
        cmd("SET")
            .arg(&other.0)
            .arg("ready:new")
            .exec(&mut conn)
            .unwrap();
        Some("late".into())
    });
    assert_eq!(late, Err(CacheError::Expired));
    assert_eq!(cache.get_or_compute(&other, never).unwrap(), "new");
    let full = "x".repeat(MAX_BYTES);
    cmd("SET")
        .arg(&other.0)
        .arg(format!("ready:{full}"))
        .exec(&mut conn)
        .unwrap();
    assert_eq!(cache.get_or_compute(&other, never).unwrap(), full);
    for raw in [format!("ready:{full}x").into_bytes(), vec![0xff]] {
        cmd("SET").arg(&other.0).arg(raw).exec(&mut conn).unwrap();
        assert_eq!(
            cache.get_or_compute(&other, never),
            Err(CacheError::Invalid)
        );
    }
    cmd("SET").arg(&other.0).arg("").exec(&mut conn).unwrap();
    assert_eq!(cache.get_or_compute(&other, never), Err(CacheError::Busy));
    cmd("SET")
        .arg(&other.0)
        .arg("corrupt")
        .exec(&mut conn)
        .unwrap();
    assert_eq!(
        cache.get_or_compute(&other, never),
        Err(CacheError::Invalid)
    );
}
