package main

import "testing"

func TestGreeting(t *testing.T) {
	if got := greeting(); got != "hello from coffee" {
		t.Fatalf("greeting() = %q", got)
	}
}
