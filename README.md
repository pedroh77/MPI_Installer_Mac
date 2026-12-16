# MPI Installer for macOS

A command-line tool for inspecting and installing `.mpi` mod packages on Apple Silicon Macs. [MacBeth](https://github.com/pedroh77/MacBeth) uses it to install Tale of Two Wastelands (TTW).

Download `mpi_installer-macos-arm64` from [Releases](https://github.com/pedroh77/MPI_Installer_Mac/releases) and run these commands from the download folder. Replace the example paths with your own.

```sh
chmod +x mpi_installer-macos-arm64
./mpi_installer-macos-arm64 inspect --mpi "/path/to/TTW.mpi"
./mpi_installer-macos-arm64 install --mpi "/path/to/TTW.mpi" \
  --fo3 "/path/to/Fallout 3" --fnv "/path/to/Fallout New Vegas" \
  --dest "/path/to/TTW output"
```

Based on [SulfurNitride’s TTW Linux Installer](https://github.com/SulfurNitride/TTW_Linux_Installer).
