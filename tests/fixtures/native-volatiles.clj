(ns portable.volatiles)

(defn use-one [f x]
  (f x))

(defn use-two [f x y]
  (f x y))

(let [v (use-one clojure.core/volatile! nil)
      alias v]
  (prn [:initial @v (use-one deref v) (= alias v)
        (= v (volatile! nil))])
  (let [deref (fn [_] :shadow)]
    (prn [:prefix @alias (deref alias)]))
  (prn [:reset (use-two vreset! alias false) (clojure.core/deref v)])
  (prn [:swap (vswap! v (fn [value] (prn [:previous value]) nil)) @alias]))

(defn staged-swap [a b turns]
  (clojure.core/vswap!
    (do (vreset! turns (inc @turns))
        (prn [:target @turns])
        (if (= @turns 1) a b))
    (do (prn [:function @a @b])
        (vreset! b 30)
        (fn [current delta suffix]
          (prn [:callback current delta suffix @a @b])
          (vreset! a 70)
          (+ current delta)))
    (do (prn [:arg @b]) (vreset! b 40) 2)
    (do (prn [:suffix @a]) :done)))

(let [a (volatile! 10)
      b (volatile! 20)
      turns (volatile! 0)
      value (staged-swap a b turns)]
  (prn [:done value @a @b @turns]))

(defn retained-callback [cell]
  (fn [f delta]
    (vswap! cell f delta)))

(let [cell (volatile! 1)
      update (retained-callback cell)]
  (prn [:retained (update + 4) @cell (update + 5) @cell]))
