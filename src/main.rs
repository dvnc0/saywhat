use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "saywhat")]
#[command(about = "Pipe text to an LLM and ask questions about it")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// The question to ask about the piped input
    #[arg(trailing_var_arg = true)]
    question: Vec<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize or update the configuration
    Init {
        /// API base URL (e.g., https://api.openai.com/v1 or http://localhost:8080/v1)
        #[arg(long)]
        api_url: String,

        /// API key for authentication
        #[arg(long)]
        api_key: Option<String>,

        /// Model to use (e.g., gpt-4, gpt-3.5-turbo)
        #[arg(long, default_value = "gpt-4")]
        model: String,

        /// Skip SSL certificate verification (for self-signed certs)
        #[arg(long)]
        insecure: bool,
    },
    /// Show current configuration
    Config,
}

#[derive(Serialize, Deserialize, Default)]
struct Config {
    api_url: String,
    api_key: Option<String>,
    model: String,
    #[serde(default)]
    insecure: bool,
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<Message>,
}

#[derive(Serialize)]
struct Message {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: String,
}

fn config_path() -> PathBuf {
    let config_dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("saywhat");
    std::fs::create_dir_all(&config_dir).ok();
    config_dir.join("config.toml")
}

fn load_config() -> Result<Config, String> {
    let path = config_path();
    if !path.exists() {
        return Err(format!(
            "No configuration found. Run 'saywhat init' first.\n\
             Example: saywhat init --api-url https://api.openai.com/v1 --api-key YOUR_KEY"
        ));
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read config: {}", e))?;
    toml::from_str(&content).map_err(|e| format!("Failed to parse config: {}", e))
}

fn save_config(config: &Config) -> Result<(), String> {
    let path = config_path();
    let content = toml::to_string_pretty(config)
        .map_err(|e| format!("Failed to serialize config: {}", e))?;
    std::fs::write(&path, content).map_err(|e| format!("Failed to write config: {}", e))
}

async fn query_llm(config: &Config, context: &str, question: &str) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(config.insecure)
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;

    let prompt = format!(
        "You are a helpful assistant. The user will provide some text content and ask a question about it. \
         Answer concisely and directly.\n\n\
         --- BEGIN CONTENT ---\n{}\n--- END CONTENT ---\n\n\
         Question: {}",
        context, question
    );

    let request = ChatRequest {
        model: config.model.clone(),
        messages: vec![Message {
            role: "user".to_string(),
            content: prompt,
        }],
    };

    let url = format!("{}/chat/completions", config.api_url.trim_end_matches('/'));

    let mut req = client.post(&url).json(&request);

    if let Some(ref api_key) = config.api_key {
        req = req.header("Authorization", format!("Bearer {}", api_key));
    }

    let response = req
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("API error ({}): {}", status, body));
    }

    let chat_response: ChatResponse = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    chat_response
        .choices
        .first()
        .map(|c| c.message.content.clone())
        .ok_or_else(|| "No response from LLM".to_string())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Some(Commands::Init {
            api_url,
            api_key,
            model,
            insecure,
        }) => {
            let config = Config {
                api_url,
                api_key,
                model,
                insecure,
            };
            match save_config(&config) {
                Ok(()) => println!("Configuration saved to {}", config_path().display()),
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Some(Commands::Config) => match load_config() {
            Ok(config) => {
                println!("Configuration file: {}", config_path().display());
                println!("API URL: {}", config.api_url);
                println!(
                    "API Key: {}",
                    config
                        .api_key
                        .as_ref()
                        .map(|k| format!("{}...", &k[..k.len().min(8)]))
                        .unwrap_or_else(|| "(not set)".to_string())
                );
                println!("Model: {}", config.model);
                println!("Insecure: {}", config.insecure);
            }
            Err(e) => {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        },
        None => {
            let question = cli.question.join(" ");
            if question.is_empty() {
                eprintln!("Usage: <command> | saywhat \"your question here\"");
                eprintln!("Run 'saywhat --help' for more information.");
                std::process::exit(1);
            }

            let config = match load_config() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            };

            let mut input = String::new();
            if atty::is(atty::Stream::Stdin) {
                eprintln!("Warning: No piped input detected. Reading from stdin (Ctrl+D to end)...");
            }
            io::stdin()
                .read_to_string(&mut input)
                .expect("Failed to read stdin");

            if input.trim().is_empty() {
                eprintln!("Error: No input provided. Pipe some text to saywhat.");
                std::process::exit(1);
            }

            match query_llm(&config, &input, &question).await {
                Ok(response) => println!("{}", response),
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
    }
}
