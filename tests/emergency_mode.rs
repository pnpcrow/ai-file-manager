//! Emergency mode turns the local AI off for the whole process, so it has its own test
//! binary.

use ai_file_manager::ai_runtime::ModelInstallerHub;
use ai_file_manager::llm::installer;

#[test]
fn emergency_mode_turns_off_the_local_ai_and_installs() {
    assert_eq!(installer::local_ai_off(), None);
    installer::turn_off_local_ai("Cannot lock x".into());
    installer::turn_off_local_ai("second".into());
    assert_eq!(installer::local_ai_off(), Some("Cannot lock x"));
    assert_eq!(installer::default_layout(), None);
    assert_eq!(ModelInstallerHub::default().layout, None);
}
