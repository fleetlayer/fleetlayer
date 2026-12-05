use std::path::Path;

use fleetlayer_sync::Lb;
use fleetlayer_sync::model::core_config::Config;

#[tokio::test]
async fn read_only_instance_needs_an_existing_database() {
    let config = Config { read_only: true, ..fleetlayer_sync_testutil::test_config() };

    assert!(Lb::init(config.clone()).await.is_err());
    assert!(!Path::new(&config.writeable_path).join("CoreV5").exists());
}
