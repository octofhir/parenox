(ns sample.entry)

(defn -main
  ([x & more] (prn [:more x more *command-line-args*]))
  ([] (prn [:empty *command-line-args*]))
  ([x] (prn [:fixed x *command-line-args*])))
