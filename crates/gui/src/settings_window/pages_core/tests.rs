use super::Settings;

#[test]
fn quick_host_labels_distinguish_local_and_duplicate_names_without_exposing_addresses() {
    let mut settings = Settings::parse_json(&serde_json::json!({"remote_hosts":[
        {"id":"a", "name":"This Computer", "address":"ssh://private@alpha.invalid"},
        {"id":"b", "name":"Lab", "address":"https://beta.invalid"},
        {"id":"c", "name":"Lab", "address":"https://gamma.invalid"},
        {"id":"d", "name":"Lab", "address":"/private/a.sock"},
        {"id":"e", "name":"Lab", "address":"/private/b.sock"}
    ]}));
    let options = super::quick_host_options(&settings);
    let labels: Vec<_> = options.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(labels[0], "This Computer");
    assert_eq!(labels[1], "This Computer · alpha.invalid");
    assert_eq!(labels[2], "Lab · beta.invalid");
    assert_eq!(labels[3], "Lab · gamma.invalid");
    assert_eq!(labels.iter().collect::<std::collections::HashSet<_>>().len(), labels.len());
    assert!(!labels.join(" ").contains("private"));
    settings.remote_hosts.reverse();
    let reordered = super::quick_host_options(&settings);
    assert!(options.iter().all(|option| reordered.contains(option)));
}
