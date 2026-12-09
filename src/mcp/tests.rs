use super::*;
use skillvolution_system1::protocol::THRESHOLD;

/// The `enum` of `property` in the input schema of `tool`.
fn schema_enum(tool: &str, property: &str) -> Vec<String> {
    let tools = tools(false);
    let tool = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == tool)
        .unwrap_or_else(|| panic!("no tool {tool}"));
    let property = &tool["inputSchema"]["properties"][property];
    let values = property["enum"]
        .as_array()
        .or_else(|| property["items"]["enum"].as_array())
        .unwrap_or_else(|| panic!("no enum: {property}"));
    values
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

#[test]
fn schema_enums_match_the_values_the_server_accepts() {
    let agent_clients: Vec<&str> = ClientKind::with_agents().map(ClientKind::token).collect();
    assert_eq!(schema_enum("list_models", "client"), owned(&agent_clients));
    assert_eq!(
        schema_enum("list_models", "tier"),
        owned(&crate::vault::TIERS)
    );
    assert_eq!(
        schema_enum("publish_agent", "tier"),
        owned(&crate::vault::TIERS)
    );
    assert_eq!(
        schema_enum("publish_agent", "tools"),
        owned(&crate::vault::TOOLS)
    );
    assert_eq!(
        schema_enum("publish_agent", "effort"),
        owned(&crate::vault::EFFORTS)
    );
}

#[test]
fn the_system1_descriptions_state_the_current_threshold() {
    let tools = tools(true);
    for name in ["search_skills", "search_agents"] {
        let tool = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains(&format!("{THRESHOLD:.3}")), "{name}");
        assert!(!description.contains("0.700"), "{name}");
    }
}
