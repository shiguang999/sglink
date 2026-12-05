package session

import "testing"

func TestChooseCodecAV1(t *testing.T) {
	all := CodecCapH264 | CodecCapH265 | CodecCapAV1
	cases := []struct {
		vc   uint8
		vp   byte
		hc   uint8
		hp   byte
		want byte
		why  string
	}{
		{all, CodecH264, all, CodecH264, CodecAV1, "auto both sides with AV1"},
		{CodecCapH264 | CodecCapH265, CodecH264, all, CodecH264, CodecH264, "viewer without AV1"},
		{all, CodecH264, CodecCapH264, CodecH264, CodecH264, "host without an AV1 card"},
		{all, CodecH265, all, CodecH264, CodecH265, "viewer prefers H.265"},
		{all, CodecH264, all, CodecH265, CodecH265, "host prefers H.265"},
		{CodecCapH264, CodecH264, all, CodecAV1, CodecH264, "h264-only viewer"},
		{0, CodecJPEG, all, CodecH264, CodecJPEG, "jpeg viewer"},
	}
	for _, c := range cases {
		if got := chooseCodec(c.vc, c.vp, c.hc, c.hp); got != c.want {
			t.Errorf("%s: got %s want %s", c.why, CodecName(got), CodecName(c.want))
		}
	}
	// A v1.24 host masks caps with H.264|H.265 and never sees AV1.
	old := uint8(CodecCapH264 | CodecCapH265)
	caps, _, _ := decodeCodecCaps(encodeCodecCaps(all, CodecH264))
	if caps&old != old || caps&CodecCapAV1 == 0 {
		t.Fatalf("caps %b", caps)
	}
	if m, p := ParseCodecPref("AV1"); m != codecCapAll || p != CodecAV1 {
		t.Fatalf("parse av1: %b %d", m, p)
	}
	if m, _ := ParseCodecPref("h264"); m&CodecCapAV1 != 0 {
		t.Fatal("h264 setting must exclude AV1")
	}
}

func TestCodecCaps444Bit(t *testing.T) {
	caps, _, err := decodeCodecCaps(encodeCodecCaps(CodecCapH264|CodecCap444, CodecH264))
	if err != nil || caps&CodecCap444 == 0 {
		t.Fatalf("444 bit lost: %b", caps)
	}
	if got := chooseCodec(caps, CodecH264, CodecCapH264, CodecH264); got != CodecH264 {
		t.Fatalf("codec %d", got)
	}
	// A v1.24 host masks with H.264|H.265 only.
	if old := (CodecCapH264 | CodecCap444) & (CodecCapH264 | CodecCapH265); old != CodecCapH264 {
		t.Fatal("old mask")
	}
}
