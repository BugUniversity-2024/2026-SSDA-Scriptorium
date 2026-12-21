//! Binary entrypoint: everything is assembled in `scriptorium::app`.

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    scriptorium::app::run().await
}
