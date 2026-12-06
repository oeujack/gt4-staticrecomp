// TASK-175: the call the --boot-hook port (scripts/prepare_external_vulkan.py) makes right after ps2::boot(), when the IOP
// kernel has just been reset and before the guest loads any IOP module. Everything that must register IOP services
// before the game's first module load starts here. With no LAN switch set, nothing is registered and the runtime is
// exactly the runtime of a port without the hook.
#include "lan_iop.hpp"

void gt4_after_boot() { gt4::lan::install_after_iop_boot(); }
