package main

import (
	"fmt"
	"net/http"
)

// Store keeps greetings by name. Try completion after `s.` and Ctrl+click.
type Store struct {
	greetings map[string]string
}

func NewStore() *Store {
	return &Store{greetings: map[string]string{"en": "Hello", "fr": "Bonjour"}}
}

func (s *Store) Greet(lang, name string) string {
	g, ok := s.greetings[lang]
	if !ok {
		g = s.greetings["en"]
	}
	return fmt.Sprintf("%s, %s!", g, name)
}

func main() {
	s := NewStore()
	http.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintln(w, s.Greet(r.URL.Query().Get("lang"), "Phorge"))
	})
	fmt.Println(s.Greet("fr", "Go"))
}
