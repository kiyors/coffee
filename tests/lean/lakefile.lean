import Lake
open Lake DSL

package hello

@[default_target]
lean_exe hello where
  root := `Main
