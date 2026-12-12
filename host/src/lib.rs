use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use rusty_register::RustyRegisterServiceProvider;
use rusty_register_payglocal::PayGlocalServiceProvider;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            providers.add(RustyRegisterServiceProvider);
            providers.add(PayGlocalServiceProvider);
        })
        .with_seeders(|seeders, _| {
            seeders.discover("rusty_register");
        })
        .with_routing(|routing, _| {
            routing.channels(rusty_register::channels).health("/up");
        })
}

pub fn create() -> Application {
    configure().create()
}
