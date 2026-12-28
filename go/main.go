package main

import (
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
	"unicode"
	"unicode/utf8"
)

func setting(key, fallback string) string {
	if value, ok := os.LookupEnv(key); ok {
		return value
	}
	return fallback
}

type settings struct {
	greeting, timeFormat, defaultSession, state string
}

func loadSettings(preview bool) (settings, error) {
	path := ""
	if !preview {
		path = os.Getenv("GREETER_STATE")
	}
	if path == "" && !preview {
		cache, err := os.UserCacheDir()
		if err != nil {
			return settings{}, err
		}
		path = filepath.Join(cache, "minimal-greeter", "state.json")
	}
	return settings{
		setting("GREETER_GREETING", "Welcome back!"),
		setting("GREETER_TIME_FORMAT", "%F %R"),
		setting("GREETER_DEFAULT_SESSION", "hyprland"),
		path,
	}, nil
}

type state struct {
	LastUser string            `json:"last_user"`
	Sessions map[string]string `json:"sessions"`
}

func (s state) save(path string) error {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	file, err := os.CreateTemp(dir, ".state-*")
	if err != nil {
		return err
	}
	defer os.Remove(file.Name())
	writeErr := json.NewEncoder(file).Encode(s)
	if err := errors.Join(writeErr, file.Close()); err != nil {
		return err
	}
	return os.Rename(file.Name(), path)
}

type session struct {
	id, name, desktop string
	argv              []string
}

var desktopUnescape = strings.NewReplacer(`\s`, " ", `\n`, "\n", `\t`, "\t", `\r`, "\r", `\\`, `\`)

// Parse the common desktop-entry Exec syntax without invoking a shell.
func execArgs(command, name, path, icon string) []string {
	var words []string
	var word strings.Builder
	var quoted, escaped, active bool
	for _, r := range command {
		switch {
		case escaped:
			word.WriteRune(r)
			escaped = false
		case r == '\\':
			escaped, active = true, true
		case r == '"':
			quoted, active = !quoted, true
		case !quoted && strings.ContainsRune(" \t\r\n", r):
			if active {
				words = append(words, word.String())
				word.Reset()
				active = false
			}
		default:
			word.WriteRune(r)
			active = true
		}
	}
	if quoted || escaped {
		return nil
	}
	if active {
		words = append(words, word.String())
	}
	var argv []string
	for _, word := range words {
		switch word {
		case "%f", "%F", "%u", "%U":
		case "%c":
			argv = append(argv, name)
		case "%k":
			argv = append(argv, path)
		case "%i":
			if icon != "" {
				argv = append(argv, "--icon", icon)
			}
		default:
			arg := strings.ReplaceAll(word, "%%", "\x00")
			if strings.Contains(arg, "%") {
				return nil
			}
			argv = append(argv, strings.ReplaceAll(arg, "\x00", "%"))
		}
	}
	if len(argv) == 0 || argv[0] == "" {
		return nil
	}
	return argv
}

func readSessions() []session {
	var defaults []string
	for _, dir := range filepath.SplitList(setting("XDG_DATA_DIRS", "/usr/local/share:/usr/share")) {
		if dir != "" {
			defaults = append(defaults, filepath.Join(dir, "wayland-sessions"))
		}
	}
	var sessions []session
	seen := make(map[string]bool)
	for _, dir := range filepath.SplitList(setting("GREETER_SESSION_DIRS", strings.Join(defaults, ":"))) {
		if dir == "" {
			continue
		}
		files, err := os.ReadDir(dir)
		if err != nil {
			continue
		}
		for _, file := range files {
			filename := file.Name()
			if !strings.HasSuffix(filename, ".desktop") {
				continue
			}
			id := strings.TrimSuffix(filename, ".desktop")
			if seen[id] {
				continue
			}
			path := filepath.Join(dir, filename)
			data, err := os.ReadFile(path)
			if err != nil {
				continue
			}
			values := make(map[string]string)
			inEntry := false
			for _, line := range strings.Split(string(data), "\n") {
				line = strings.TrimSpace(line)
				if strings.HasPrefix(line, "[") {
					if inEntry {
						break
					}
					inEntry = line == "[Desktop Entry]"
				} else if inEntry && !strings.HasPrefix(line, "#") {
					if key, value, ok := strings.Cut(line, "="); ok {
						values[key] = value
					}
				}
			}
			if values["Hidden"] == "true" || values["NoDisplay"] == "true" {
				continue
			}
			name := desktopUnescape.Replace(values["Name"])
			if name == "" {
				name = id
			}
			argv := execArgs(desktopUnescape.Replace(values["Exec"]), name, path, values["Icon"])
			if argv != nil {
				desktop := strings.ReplaceAll(strings.TrimRight(values["DesktopNames"], ";"), ";", ":")
				sessions = append(sessions, session{id, name, desktop, argv})
				seen[id] = true
			}
		}
	}
	slices.SortFunc(sessions, func(a, b session) int {
		if order := strings.Compare(a.name, b.name); order != 0 {
			return order
		}
		return strings.Compare(a.id, b.id)
	})
	return sessions
}

func users() []string {
	data, err := exec.Command("getent", "passwd").Output()
	if err != nil {
		return nil
	}
	var names []string
	for _, line := range strings.Split(string(data), "\n") {
		fields := strings.SplitN(line, ":", 4)
		if len(fields) == 4 {
			uid, err := strconv.Atoi(fields[2])
			if err == nil && uid >= 1000 && uid <= 60000 {
				names = append(names, fields[0])
			}
		}
	}
	slices.Sort(names)
	return slices.Compact(names)
}

type response struct {
	Type        string `json:"type"`
	Description string `json:"description"`
	MessageType string `json:"auth_message_type"`
	Message     string `json:"auth_message"`
}

func request(socket net.Conn, kind string, fields map[string]any) (response, error) {
	message := map[string]any{"type": kind}
	for key, value := range fields {
		message[key] = value
	}
	var reply response
	payload, err := json.Marshal(message)
	if err != nil {
		return reply, err
	}
	frame := binary.NativeEndian.AppendUint32(nil, uint32(len(payload)))
	if _, err := socket.Write(append(frame, payload...)); err != nil {
		return reply, err
	}
	var header [4]byte
	if _, err := io.ReadFull(socket, header[:]); err != nil {
		return reply, err
	}
	size := binary.NativeEndian.Uint32(header[:])
	if size > 1024*1024 {
		return reply, errors.New("greetd response is too large")
	}
	payload = make([]byte, size)
	if _, err := io.ReadFull(socket, payload); err != nil {
		return reply, err
	}
	err = json.Unmarshal(payload, &reply)
	return reply, err
}

func stty(args ...string) ([]byte, error) {
	cmd := exec.Command("stty", args...)
	cmd.Stdin = os.Stdin
	return cmd.Output()
}

func safe(s string) string {
	return strings.Map(func(r rune) rune {
		if unicode.IsControl(r) {
			return -1
		}
		return r
	}, s)
}

type screen struct {
	settings settings
	stop     <-chan os.Signal
}

type inputKind int

const (
	textInput inputKind = iota
	backInput
	sessionsInput
)

type input struct {
	kind inputKind
	text string
}

func (s screen) read(lines []string, prompt string, secret bool) (input, error) {
	var value []byte
	var clock string
	var updated time.Time
	redraw := true
	for {
		select {
		case <-s.stop:
			return input{}, errors.New("interrupted")
		default:
		}
		if time.Since(updated) >= time.Second {
			data, _ := exec.Command("date", "+"+s.settings.timeFormat).Output()
			next := safe(string(data))
			redraw = redraw || next != clock
			clock, updated = next, time.Now()
		}
		if redraw {
			var frame strings.Builder
			fmt.Fprintf(&frame, "\x1b[H\x1b[2J %s  %s\r\n\r\n", safe(s.settings.greeting), clock)
			reserved := 4
			if s.settings.state == "" {
				fmt.Fprint(&frame, " Preview: demo password is demo\r\n")
				reserved++
			}
			start := 0
			if data, err := stty("size"); err == nil {
				var height int
				if _, err := fmt.Sscan(string(data), &height); err == nil && height > 0 {
					start = max(0, len(lines)-max(0, height-reserved))
				}
			}
			for _, line := range lines[start:] {
				fmt.Fprintf(&frame, " %s\r\n", safe(line))
			}
			shown := safe(string(value))
			if secret {
				shown = strings.Repeat("*", utf8.RuneCount(value))
			}
			fmt.Fprintf(&frame, " %s %s", safe(prompt), shown)
			if _, err := io.WriteString(os.Stdout, frame.String()); err != nil {
				return input{}, err
			}
			redraw = false
		}
		var key [1]byte
		n, err := syscall.Read(int(os.Stdin.Fd()), key[:])
		if err == syscall.EINTR {
			continue
		}
		if err != nil {
			return input{}, err
		}
		if n == 0 {
			continue // VTIME expired.
		}
		switch key[0] {
		case 3:
			return input{}, errors.New("interrupted")
		case 19:
			return input{kind: sessionsInput}, nil
		case 27:
			// Consume a pending ANSI key sequence (e.g. arrows and F-keys).
			if n, err := syscall.Read(int(os.Stdin.Fd()), key[:]); err == nil && n == 1 {
				if key[0] == '[' || key[0] == 'O' {
					for {
						n, err = syscall.Read(int(os.Stdin.Fd()), key[:])
						if err != nil || n != 1 || key[0] >= 0x40 {
							break
						}
					}
					continue
				}
			}
			return input{kind: backInput}, nil
		case '\r', '\n':
			if utf8.Valid(value) {
				return input{text: string(value)}, nil
			}
		case 8, 127:
			if len(value) > 0 {
				_, size := utf8.DecodeLastRune(value)
				value = value[:len(value)-size]
			}
		default:
			if key[0] >= 32 && len(value) < 4096 {
				value = append(value, key[0])
				if !utf8.Valid(value) {
					continue
				}
			}
		}
		redraw = true
	}
}

func (s screen) menu(labels []string, title, notice string, manual bool) (string, error) {
	page, count := 0, max(1, (len(labels)+4)/5)
	for {
		lines := []string{notice, fmt.Sprintf("%s (%d/%d)", title, page+1, count)}
		for i := page * 5; i < min(len(labels), page*5+5); i++ {
			lines = append(lines, fmt.Sprintf("%d  %s", i+1, labels[i]))
		}
		prompt := "Number ([ / ] page, Esc back):"
		if manual {
			prompt = "Number or username ([ / ] page):"
		}
		answer, err := s.read(lines, prompt, false)
		if err != nil {
			return "", err
		}
		switch answer.kind {
		case backInput:
			if !manual {
				return "", nil
			}
		case textInput:
			entry := strings.TrimSpace(answer.text)
			switch entry {
			case "[":
				page = max(0, page-1)
			case "]":
				page = min(count-1, page+1)
			default:
				if index, err := strconv.Atoi(entry); err == nil && index >= 1 && index <= len(labels) {
					if manual {
						return labels[index-1], nil
					}
					return entry, nil
				}
				if manual && entry != "" {
					return strings.TrimPrefix(entry, "@"), nil
				}
				notice = "Choose a number from the list."
			}
		}
	}
}

func (s screen) chooseSession(sessions []session) (int, error) {
	labels := make([]string, len(sessions))
	for i, session := range sessions {
		labels[i] = session.name
	}
	choice, err := s.menu(labels, "Wayland session", "", false)
	index, _ := strconv.Atoi(choice)
	return index - 1, err
}

func (s screen) login(send func(string, map[string]any) (response, error), sessions []session, history state) error {
	user, notice := history.LastUser, ""
	for {
		if user == "" {
			var err error
			accounts := []string{"demo", "guest"}
			if s.settings.state != "" {
				accounts = users()
			}
			user, err = s.menu(accounts, "User", notice, true)
			if err != nil {
				return err
			}
			if user == "" {
				continue
			}
		}
		selected := slices.IndexFunc(sessions, func(item session) bool { return item.id == history.Sessions[user] })
		if selected < 0 {
			selected = slices.IndexFunc(sessions, func(item session) bool {
				return strings.EqualFold(item.id, s.settings.defaultSession)
			})
		}
		if selected < 0 {
			var err error
			selected, err = s.chooseSession(sessions)
			if err != nil {
				return err
			}
			if selected < 0 {
				user = ""
				continue
			}
		}
		reply, err := send("create_session", map[string]any{"username": user})
		for err == nil {
			item := sessions[selected]
			current := fmt.Sprintf("%s / %s   (Esc: user, Ctrl-S: session)", user, item.name)
			switch reply.Type {
			case "success":
				env := []string{"XDG_SESSION_TYPE=wayland", "XDG_SESSION_DESKTOP=" + item.id}
				if item.desktop != "" {
					env = append(env, "XDG_CURRENT_DESKTOP="+item.desktop)
				}
				reply, err = send("start_session", map[string]any{"cmd": item.argv, "env": env})
				if err != nil {
					return err
				}
				if reply.Type == "success" {
					history.LastUser = user
					history.Sessions[user] = item.id
					if s.settings.state != "" {
						if err := history.save(s.settings.state); err != nil {
							fmt.Fprintln(os.Stderr, "could not remember session:", err)
						}
					}
					return nil
				}
				if reply.Type != "error" {
					return errors.New("unexpected start_session response")
				}
			case "error":
				if _, err := send("cancel_session", nil); err != nil {
					return err
				}
				notice = reply.Description
				if notice == "" {
					notice = "Login failed."
				}
				answer, err := s.read([]string{current, notice}, "Enter to retry or Esc to choose user:", false)
				if err != nil {
					return err
				}
				if answer.kind == backInput {
					user = ""
					break
				}
				if answer.kind == sessionsInput {
					index, err := s.chooseSession(sessions)
					if err != nil {
						return err
					}
					if index >= 0 {
						selected = index
					}
				}
				notice = ""
				reply, err = send("create_session", map[string]any{"username": user})
				if err != nil {
					return err
				}
			case "auth_message":
				lines := []string{current, notice}
				prompt := reply.Message
				informational := reply.MessageType == "info" || reply.MessageType == "error"
				if informational {
					lines = append(lines, strings.Split(reply.Message, "\n")...)
					prompt = "Enter to continue"
				} else if reply.MessageType != "secret" && reply.MessageType != "visible" {
					return errors.New("unknown PAM message type")
				} else if parts := strings.Split(strings.TrimRight(prompt, "\n"), "\n"); len(parts) > 1 {
					lines = append(lines, parts[:len(parts)-1]...)
					prompt = parts[len(parts)-1]
				}
				answer, err := s.read(lines, prompt, reply.MessageType == "secret")
				if err != nil {
					_, _ = send("cancel_session", nil)
					return err
				}
				switch answer.kind {
				case textInput:
					var text any
					if !informational {
						text = answer.text
					}
					reply, err = send("post_auth_message_response", map[string]any{"response": text})
					if err != nil {
						return err
					}
					notice = ""
				case backInput:
					if _, err := send("cancel_session", nil); err != nil {
						return err
					}
					user, notice = "", ""
				case sessionsInput:
					index, err := s.chooseSession(sessions)
					if err != nil {
						return err
					}
					if index >= 0 {
						selected = index
					}
				}
			default:
				return errors.New("unexpected greetd response")
			}
			if user == "" {
				break
			}
		}
		if err != nil {
			return err
		}
	}
}

func previewReply(kind string, fields map[string]any) (response, error) {
	switch kind {
	case "create_session":
		return response{Type: "auth_message", MessageType: "secret", Message: "Password:"}, nil
	case "post_auth_message_response":
		if fields["response"] != "demo" {
			return response{Type: "error", Description: "Demo password is demo."}, nil
		}
	case "start_session", "cancel_session":
	default:
		return response{}, errors.New("unknown preview request")
	}
	return response{Type: "success"}, nil
}

func run(preview bool) error {
	settings, err := loadSettings(preview)
	if err != nil {
		return err
	}
	send := previewReply
	var sessions []session
	if preview {
		sessions = []session{
			{id: "hyprland", name: "Hyprland", desktop: "Hyprland", argv: []string{"hyprland"}},
			{id: "sway", name: "Sway", desktop: "Sway", argv: []string{"sway"}},
		}
	} else {
		socketPath := os.Getenv("GREETD_SOCK")
		if socketPath == "" {
			return errors.New("GREETD_SOCK is not set")
		}
		socket, err := net.Dial("unix", socketPath)
		if err != nil {
			return err
		}
		defer socket.Close()
		send = func(kind string, fields map[string]any) (response, error) {
			return request(socket, kind, fields)
		}
		sessions = readSessions()
	}
	if len(sessions) == 0 {
		return errors.New("no Wayland sessions found")
	}
	var history state
	if !preview {
		if data, err := os.ReadFile(settings.state); err == nil {
			if json.Unmarshal(data, &history) != nil {
				history = state{}
			}
		}
	}
	if history.Sessions == nil {
		history.Sessions = make(map[string]string)
	}
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGTERM, syscall.SIGINT, syscall.SIGHUP)
	defer signal.Stop(stop)
	mode, err := stty("-g")
	if err != nil {
		return fmt.Errorf("read terminal mode: %w", err)
	}
	defer stty(strings.TrimSpace(string(mode)))
	if _, err := stty("raw", "-echo", "min", "0", "time", "2"); err != nil {
		return fmt.Errorf("set terminal mode: %w", err)
	}
	fmt.Print("\x1b[?1049h")
	defer fmt.Print("\x1b[H\x1b[2J\x1b[?1049l")
	return (screen{settings, stop}).login(send, sessions, history)
}

func main() {
	preview := len(os.Args) == 2 && os.Args[1] == "--preview"
	if len(os.Args) != 1 && !preview {
		fmt.Fprintln(os.Stderr, "Usage: greeter [--preview]")
		os.Exit(2)
	}
	if err := run(preview); err != nil {
		fmt.Fprintln(os.Stderr, "greeter:", err)
		os.Exit(1)
	}
	if preview {
		fmt.Println("Preview: demo login accepted. No session started.")
	}
}
