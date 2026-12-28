package main

import (
	"fmt"
	"os"
)

func number(s string) int64 {
	if len(s) == 0 || len(s) > 9 || s[0] == '0' {
		return 0
	}
	var n int64
	for i := 0; i < len(s); i++ {
		b := s[i]
		if b < '0' || b > '9' {
			return 0
		}
		n = n*10 + int64(b-'0')
	}
	return n
}

func sortWindows(values *[1024]int64, remaining, state int64) int {
	var sum, weighted, p95 int64
	for remaining > 0 {
		size := min(remaining, int64(len(values)))
		var before int64
		for i := int64(0); i < size; i++ {
			state = state * 48271 % 2147483647
			values[i] = state % 10000
			before += values[i]
		}
		for gap := size / 2; gap > 0; gap /= 2 {
			for i := gap; i < size; i++ {
				key, j := values[i], i
				for j >= gap && values[j-gap] > key {
					values[j] = values[j-gap]
					j -= gap
				}
				values[j] = key
			}
		}
		var after int64
		for i := int64(0); i < size; i++ {
			if i > 0 && values[i-1] > values[i] {
				return 1
			}
			after += values[i]
			weighted += (i + 1) * values[i]
		}
		if before != after {
			return 1
		}
		sum += after
		p95 += values[(95*size-1)/100]
		remaining -= size
	}
	fmt.Println(sum)
	fmt.Println(weighted)
	fmt.Println(p95)
	return 0
}

func simulate(count, state int64) int {
	var pending, served, admitted, drops, wait int64
	for i := int64(0); i < count; i++ {
		state = state * 48271 % 2147483647
		gap, service := state%16, (state/16)%14+1
		drained := min(pending, gap)
		served += drained
		pending -= drained
		if pending+service > 64 {
			drops++
		} else {
			wait += pending
			pending += service
			admitted += service
		}
	}
	if admitted != served+pending || pending > 64 {
		return 1
	}
	fmt.Println(drops)
	fmt.Println(wait)
	fmt.Println(pending)
	return 0
}

func main() {
	if len(os.Args) == 4 {
		count, seed := number(os.Args[2]), number(os.Args[3])
		if count > 0 && seed > 0 {
			switch os.Args[1] {
			case "sort":
				var values [1024]int64
				os.Exit(sortWindows(&values, count, seed))
			case "queue":
				os.Exit(simulate(count, seed))
			}
		}
	}
	fmt.Fprintln(os.Stderr, "usage: workload {sort|queue} count seed")
	os.Exit(2)
}
