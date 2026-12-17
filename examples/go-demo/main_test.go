package main

import "testing"

func TestGreet(t *testing.T) {
	if got := NewStore().Greet("fr", "Ada"); got != "Bonjour, Ada!" {
		t.Errorf("got %q", got)
	}
}
