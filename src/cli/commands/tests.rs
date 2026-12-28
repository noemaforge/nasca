use super::*;

#[test]
fn parse_batch_accepts_positive_integers_only() {
    assert_eq!(parse_batch("1"), Ok(1));
    assert_eq!(parse_batch("25"), Ok(25));
    assert!(parse_batch("0").is_err());
    assert!(parse_batch("-1").is_err());
    assert!(parse_batch("many").is_err());
}

#[test]
fn parse_lease_accepts_bounded_integers_only() {
    assert_eq!(parse_lease_secs("1"), Ok(1));
    assert_eq!(parse_lease_secs("60"), Ok(60));
    assert_eq!(
        parse_lease_secs(&MAX_LEASE_TTL_SECS.to_string()),
        Ok(MAX_LEASE_TTL_SECS)
    );
    assert!(parse_lease_secs("0").is_err());
    assert!(parse_lease_secs("-1").is_err());
    assert!(parse_lease_secs("86401").is_err());
    assert!(parse_lease_secs("many").is_err());
}

#[test]
fn parse_timeout_accepts_positive_integers_only() {
    assert_eq!(parse_timeout_secs("1"), Ok(1));
    assert_eq!(parse_timeout_secs("30"), Ok(30));
    assert!(parse_timeout_secs("0").is_err());
    assert!(parse_timeout_secs("-1").is_err());
    assert!(parse_timeout_secs("many").is_err());
}

#[test]
fn resolve_repo_prefers_positional_then_global_then_dot() {
    assert_eq!(
        resolve_repo(Some(Path::new("/global")), Some(Path::new("/positional"))),
        PathBuf::from("/positional")
    );
    assert_eq!(
        resolve_repo(Some(Path::new("/global")), None),
        PathBuf::from("/global")
    );
    assert_eq!(resolve_repo(None, None), PathBuf::from("."));
}
