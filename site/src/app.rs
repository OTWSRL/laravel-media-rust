use laravel::foundation::ApplicationBuilder;
use laravel::{Application, model};
use otwdesign_admin::RegistersAdmin;
use otwdesign_admin::capability::{AUTHOR, CONTRIBUTOR, EDITOR};

use crate::models::Account;
use crate::notes::{self, Notes};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(|providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
            providers.add(otwdesign_media::service_provider::<Account>());
        })
        .with_services(|app| {
            let admin = app.admin();
            // A contributor writes notes and may not upload, as in WordPress a contributor
            // writes posts: their editor has no "Add Media".
            admin
                .capability("write_notes", "Write notes")
                .roles([EDITOR, AUTHOR, CONTRIBUTOR]);
            admin.resource(Notes).icon("post").order(5);
            // This application is a member of the package's workspace, so the lock file is one up.
            admin.packages(otwdesign_admin::packages!("../Cargo.lock"));
        })
        .with_routing(|routing, _| {
            // The site's own pages run in no middleware group: no session is started for a
            // visitor. The admin brings its own routes and its own stack.
            routing.routes(|route| {
                route.get("/", async || "The site's own home page.");
                route.get("/notes/{id}", notes::show);
            });
            routing.health("/up");
        })
        .with_middleware(|middleware, _| {
            // The load balancer of the two-copy test, by its address: the one sender whose
            // word about the visitor is believed. Unset, nobody's is.
            if let Ok(proxies) = std::env::var("TRUSTED_PROXIES") {
                let listed: Vec<String> = proxies
                    .split(',')
                    .map(|proxy| proxy.trim().to_owned())
                    .filter(|proxy| !proxy.is_empty() && proxy != "*")
                    .collect();
                if !listed.is_empty() {
                    middleware.trust_proxies(listed);
                }
            }
        })
}
