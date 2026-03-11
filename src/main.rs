use clap::{Parser, Subcommand};
use f1r3fly_models::casper::v1::deploy_service_client::DeployServiceClient;
use f1r3fly_models::casper::v1::rho_data_response::Message as RhoDataResponseMessage;
use f1r3fly_models::casper::DataAtNameByBlockQuery;
use f1r3fly_models::rhoapi::expr::ExprInstance;
use f1r3fly_models::rhoapi::g_unforgeable::UnfInstance;
use f1r3fly_models::rhoapi::{GDeployId, GUnforgeable, Par};
use node_cli::f1r3fly_api::F1r3flyApi;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "rho-call", about = "Call Rholang contracts and query deploy results")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Call a deployed Rholang contract by URI + method + args
    Call(CallArgs),
    /// Get the deployId channel output for a previously submitted deploy
    Result(ResultArgs),
    /// Get data from the deployId channel given a deploy ID and block hash
    GetDataAtDeployId(GetDataAtDeployIdArgs),
}

#[derive(Parser)]
struct CallArgs {
    /// Registry URI (rho:id:...)
    uri: String,

    /// Contract method name (e.g. "getNonce", "lock"). Use --no-method to skip.
    method: String,

    /// Arguments to pass to the method.
    /// Bare number → Rholang int, "..." → string, true/false → bool,
    /// [...] → list, {...} → map, anything else → string fallback.
    args: Vec<String>,

    #[command(flatten)]
    node: NodeArgs,

    /// Use 5 billion phlo limit (needed for large deploys)
    #[arg(short = 'b', long)]
    big_phlo: bool,

    /// Don't pass method name, just args directly
    #[arg(long)]
    no_method: bool,

    /// Deploy only — don't propose or wait for block inclusion.
    /// Prints the deploy ID and exits.
    #[arg(long)]
    deploy_only: bool,

    /// Seconds between polls when waiting for block inclusion
    #[arg(long, default_value_t = 2)]
    poll_interval: u64,

    /// Max poll attempts before giving up
    #[arg(long, default_value_t = 60)]
    max_attempts: u32,
}

#[derive(Parser)]
struct ResultArgs {
    /// Deploy ID hex (the signature returned when a deploy was submitted)
    deploy_id: String,

    #[command(flatten)]
    node: NodeArgs,

    /// Seconds between polls when waiting for block inclusion
    #[arg(long, default_value_t = 2)]
    poll_interval: u64,

    /// Max poll attempts before giving up
    #[arg(long, default_value_t = 60)]
    max_attempts: u32,
}

#[derive(Parser)]
struct GetDataAtDeployIdArgs {
    /// Deploy ID hex (the signature returned when a deploy was submitted)
    #[arg(short = 'd', long = "deploy-id")]
    deploy_id: String,

    /// Block hash containing the deploy
    #[arg(short = 'b', long = "block-hash")]
    block_hash: String,

    #[command(flatten)]
    node: NodeArgs,
}

#[derive(Parser, Clone)]
struct NodeArgs {
    /// Node hostname
    #[arg(short = 'H', long, default_value = "localhost", env = "ASI_NODE_HOST")]
    host: String,

    /// gRPC port
    #[arg(short, long, default_value_t = 40402, env = "ASI_GRPC_PORT")]
    port: u16,

    /// HTTP port (for polling deploy status). Defaults to gRPC port + 1.
    #[arg(long, env = "ASI_HTTP_PORT")]
    http_port: Option<u16>,

    /// Private key hex (defaults to the standalone node dev key)
    #[arg(short = 'k', long, env = "ASI_CHAIN_PRIVATE_KEY",
          default_value = "5f668a7ee96d944a4494cc947e4005e172d7ab3461ee5538f1f2a45a835e9657")]
    private_key: String,
}

impl NodeArgs {
    fn http_port(&self) -> u16 {
        self.http_port.unwrap_or(self.port + 1)
    }
}

/// Convert a CLI argument string into its Rholang source representation.
fn to_rholang(arg: &str) -> String {
    // Already a quoted string: pass through as-is
    if arg.starts_with('"') && arg.ends_with('"') && arg.len() >= 2 {
        return arg.to_string();
    }
    // Boolean
    if arg == "true" || arg == "false" {
        return arg.to_string();
    }
    // Integer (possibly negative)
    if arg.parse::<i64>().is_ok() {
        return arg.to_string();
    }
    // List or map literal: pass through
    if (arg.starts_with('[') && arg.ends_with(']'))
        || (arg.starts_with('{') && arg.ends_with('}'))
    {
        return arg.to_string();
    }
    // Fallback: treat as Rholang string
    format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Build the Rholang source for calling the contract.
fn build_rholang(uri: &str, method: &str, args: &[String], no_method: bool) -> String {
    let rho_args: Vec<String> = args.iter().map(|a| to_rholang(a)).collect();

    let call_args = if no_method {
        // No method dispatch — pass args directly
        let mut parts = rho_args;
        parts.push("*retCh".to_string());
        parts.join(", ")
    } else {
        // Method dispatch: ("methodName", arg1, arg2, ..., *retCh)
        let mut parts = vec![format!("\"{}\"", method)];
        parts.extend(rho_args);
        parts.push("*retCh".to_string());
        parts.join(", ")
    };

    format!(
        r#"new deployId(`rho:rchain:deployId`),
    lookup(`rho:registry:lookup`),
    stdout(`rho:io:stdout`),
    contractCh, retCh
in {{
  lookup!(`{uri}`, *contractCh) |
  for (c <- contractCh) {{
    c!({call_args}) |
    for (@result <- retCh) {{
      stdout!(result) |
      deployId!(result)
    }}
  }}
}}"#,
        uri = uri,
        call_args = call_args,
    )
}

/// Check deploy error status, exit 1 if errored.
async fn check_deploy_error(api: &F1r3flyApi<'_>, deploy_id: &str, http_port: u16) {
    match api.get_deploy_info(deploy_id, http_port).await {
        Ok(info) => {
            if info.errored {
                eprintln!("Deploy errored (out of phlo or execution failure)");
                if let Some(err) = &info.system_deploy_error {
                    eprintln!("  System error: {}", err);
                }
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("Warning: could not check deploy status: {}", e);
        }
    }
}

/// Print deploy result data to stdout.
fn print_result(deploy_id: &str, block_hash: &str, data: &[String]) {
    eprintln!("Deploy ID: {}", deploy_id);
    eprintln!("Block:     {}", block_hash);
    if data.is_empty() {
        eprintln!("(no data on deployId channel)");
    } else {
        for item in data {
            println!("{}", item);
        }
    }
}

/// Query data sent to a deploy's `deployId` channel in a specific block.
async fn get_data_at_deploy_id(
    host: &str,
    port: u16,
    deploy_id_hex: &str,
    block_hash: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let deploy_id_bytes =
        hex::decode(deploy_id_hex).map_err(|e| format!("Invalid deploy ID hex: {}", e))?;

    let par = Par {
        unforgeables: vec![GUnforgeable {
            unf_instance: Some(UnfInstance::GDeployIdBody(GDeployId {
                sig: deploy_id_bytes.into(),
            })),
        }],
        ..Default::default()
    };

    let query = DataAtNameByBlockQuery {
        par: Some(par),
        block_hash: block_hash.to_string(),
        use_pre_state_hash: false,
    };

    let mut client =
        DeployServiceClient::connect(format!("http://{}:{}/", host, port)).await?;

    let response = client.get_data_at_name(query).await?;

    let message = response
        .get_ref()
        .message
        .as_ref()
        .ok_or("No response from getDataAtName")?;

    match message {
        RhoDataResponseMessage::Error(err) => {
            Err(format!("getDataAtName error: {}", err.messages.join("; ")).into())
        }
        RhoDataResponseMessage::Payload(payload) => {
            let mut results = Vec::new();
            for par in &payload.par {
                match extract_par_data(par) {
                    Some(data) => results.push(data),
                    None => results.push(format!("{:?}", par)),
                }
            }
            Ok(results)
        }
    }
}

fn extract_par_data(par: &Par) -> Option<String> {
    if !par.exprs.is_empty() && par.exprs[0].expr_instance.is_some() {
        let expr = &par.exprs[0];
        if let Some(instance) = &expr.expr_instance {
            match instance {
                ExprInstance::GString(s) => Some(format!("\"{}\"", s)),
                ExprInstance::GUri(u) => Some(format!("`{}`", u)),
                ExprInstance::GInt(i) => Some(i.to_string()),
                ExprInstance::GBool(b) => Some(b.to_string()),
                ExprInstance::GByteArray(bytes) => Some(format!("0x{}", hex::encode(bytes))),
                ExprInstance::EListBody(list) => {
                    let items: Vec<String> = list
                        .ps
                        .iter()
                        .map(|p| extract_par_data(p).unwrap_or_else(|| format!("{:?}", p)))
                        .collect();
                    Some(format!("[{}]", items.join(", ")))
                }
                ExprInstance::ETupleBody(tuple) => {
                    let items: Vec<String> = tuple
                        .ps
                        .iter()
                        .map(|p| extract_par_data(p).unwrap_or_else(|| format!("{:?}", p)))
                        .collect();
                    Some(format!("({})", items.join(", ")))
                }
                ExprInstance::EMapBody(map) => {
                    let items: Vec<String> = map
                        .kvs
                        .iter()
                        .map(|kv| {
                            let key = kv
                                .key
                                .as_ref()
                                .and_then(extract_par_data)
                                .unwrap_or_else(|| "?".to_string());
                            let val = kv
                                .value
                                .as_ref()
                                .and_then(extract_par_data)
                                .unwrap_or_else(|| "?".to_string());
                            format!("{}: {}", key, val)
                        })
                        .collect();
                    Some(format!("{{{}}}", items.join(", ")))
                }
                _ => Some(format!("{:?}", instance)),
            }
        } else {
            None
        }
    } else if !par.unforgeables.is_empty() {
        let unf = &par.unforgeables[0];
        match &unf.unf_instance {
            Some(UnfInstance::GDeployIdBody(id)) => {
                Some(format!("DeployId({})", hex::encode(&id.sig)))
            }
            Some(UnfInstance::GPrivateBody(p)) => {
                Some(format!("GPrivate({})", hex::encode(&p.id)))
            }
            _ => Some(format!("{:?}", unf)),
        }
    } else if !par.sends.is_empty() {
        Some("Send operation".to_string())
    } else if !par.receives.is_empty() {
        Some("Receive operation".to_string())
    } else if !par.news.is_empty() {
        Some("New declaration".to_string())
    } else {
        None
    }
}

async fn run_call(args: CallArgs) -> Result<(), Box<dyn std::error::Error>> {
    let rho_code = build_rholang(&args.uri, &args.method, &args.args, args.no_method);

    eprintln!("--- Rholang code ---");
    eprintln!("{}", rho_code);
    eprintln!("--------------------");

    let api = F1r3flyApi::new(&args.node.private_key, &args.node.host, args.node.port);
    let http_port = args.node.http_port();

    // Submit deploy
    let deploy_id = api.deploy(&rho_code, args.big_phlo, "rholang", -1).await?;
    eprintln!("Deploy ID: {}", deploy_id);

    if args.deploy_only {
        println!("{}", deploy_id);
        return Ok(());
    }

    // Poll for block inclusion (works with heartbeat/auto-propose)
    eprintln!("Waiting for block inclusion...");
    let mut block_hash: Option<String> = None;

    for attempt in 1..=args.max_attempts {
        match api.get_deploy_block_hash(&deploy_id, http_port).await {
            Ok(Some(hash)) => {
                eprintln!("Included in block {} (attempt {}/{})",
                    &hash[..16.min(hash.len())], attempt, args.max_attempts);
                block_hash = Some(hash);
                break;
            }
            Ok(None) => {
                if attempt < args.max_attempts {
                    tokio::time::sleep(Duration::from_secs(args.poll_interval)).await;
                }
            }
            Err(e) => {
                eprintln!("Poll error: {} ({}/{})", e, attempt, args.max_attempts);
                if attempt < args.max_attempts {
                    tokio::time::sleep(Duration::from_secs(args.poll_interval)).await;
                }
            }
        }
    }

    let block_hash = match block_hash {
        Some(h) => h,
        None => {
            eprintln!("Deploy not included in any block after {} attempts", args.max_attempts);
            std::process::exit(1);
        }
    };

    check_deploy_error(&api, &deploy_id, http_port).await;

    // Fetch deployId channel data
    let data = get_data_at_deploy_id(&args.node.host, args.node.port, &deploy_id, &block_hash).await?;
    print_result(&deploy_id, &block_hash, &data);
    Ok(())
}

async fn run_result(args: ResultArgs) -> Result<(), Box<dyn std::error::Error>> {
    let api = F1r3flyApi::new(&args.node.private_key, &args.node.host, args.node.port);
    let http_port = args.node.http_port();

    // Poll for block inclusion
    eprintln!("Waiting for deploy to be included in a block...");
    let mut block_hash: Option<String> = None;

    for attempt in 1..=args.max_attempts {
        match api.get_deploy_block_hash(&args.deploy_id, http_port).await {
            Ok(Some(hash)) => {
                eprintln!(
                    "Deploy included in block {} (attempt {}/{})",
                    &hash[..16.min(hash.len())],
                    attempt,
                    args.max_attempts
                );
                block_hash = Some(hash);
                break;
            }
            Ok(None) => {
                if attempt < args.max_attempts {
                    eprintln!("Not in a block yet ({}/{})", attempt, args.max_attempts);
                    tokio::time::sleep(Duration::from_secs(args.poll_interval)).await;
                }
            }
            Err(e) => {
                eprintln!("Poll error: {} ({}/{})", e, attempt, args.max_attempts);
                if attempt < args.max_attempts {
                    tokio::time::sleep(Duration::from_secs(args.poll_interval)).await;
                }
            }
        }
    }

    let block_hash = match block_hash {
        Some(h) => h,
        None => {
            eprintln!(
                "Deploy not included in any block after {} attempts",
                args.max_attempts
            );
            std::process::exit(1);
        }
    };

    check_deploy_error(&api, &args.deploy_id, http_port).await;

    // Fetch deployId channel data
    let data = get_data_at_deploy_id(&args.node.host, args.node.port, &args.deploy_id, &block_hash).await?;

    print_result(&args.deploy_id, &block_hash, &data);
    Ok(())
}

async fn run_get_data_at_deploy_id(args: GetDataAtDeployIdArgs) -> Result<(), Box<dyn std::error::Error>> {
    let data = get_data_at_deploy_id(&args.node.host, args.node.port, &args.deploy_id, &args.block_hash).await?;

    print_result(&args.deploy_id, &args.block_hash, &data);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Call(args) => run_call(args).await,
        Command::Result(args) => run_result(args).await,
        Command::GetDataAtDeployId(args) => run_get_data_at_deploy_id(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_rholang_integer() {
        assert_eq!(to_rholang("42"), "42");
        assert_eq!(to_rholang("-1"), "-1");
        assert_eq!(to_rholang("0"), "0");
    }

    #[test]
    fn test_to_rholang_string() {
        assert_eq!(to_rholang("\"hello\""), "\"hello\"");
        assert_eq!(to_rholang("\"0xABC\""), "\"0xABC\"");
    }

    #[test]
    fn test_to_rholang_bool() {
        assert_eq!(to_rholang("true"), "true");
        assert_eq!(to_rholang("false"), "false");
    }

    #[test]
    fn test_to_rholang_list() {
        assert_eq!(to_rholang("[1,2,3]"), "[1,2,3]");
        assert_eq!(to_rholang("[\"a\",\"b\"]"), "[\"a\",\"b\"]");
    }

    #[test]
    fn test_to_rholang_map() {
        assert_eq!(to_rholang("{\"k\":1}"), "{\"k\":1}");
    }

    #[test]
    fn test_to_rholang_fallback_string() {
        assert_eq!(to_rholang("hello"), "\"hello\"");
        assert_eq!(to_rholang("0xABC"), "\"0xABC\"");
    }

    #[test]
    fn test_to_rholang_escapes() {
        assert_eq!(to_rholang("has\"quote"), "\"has\\\"quote\"");
    }

    #[test]
    fn test_build_rholang_with_method() {
        let code = build_rholang(
            "rho:id:abc123",
            "lock",
            &["1000".into(), "\"0xRecipient\"".into()],
            false,
        );
        assert!(code.contains("lookup!(`rho:id:abc123`, *contractCh)"));
        assert!(code.contains("c!(\"lock\", 1000, \"0xRecipient\", *retCh)"));
    }

    #[test]
    fn test_build_rholang_no_method() {
        let code = build_rholang("rho:id:abc123", "", &["42".into()], true);
        assert!(code.contains("c!(42, *retCh)"));
        assert!(!code.contains("\"\""));
    }

    #[test]
    fn test_build_rholang_no_args() {
        let code = build_rholang("rho:id:abc123", "getNonce", &[], false);
        assert!(code.contains("c!(\"getNonce\", *retCh)"));
    }
}
